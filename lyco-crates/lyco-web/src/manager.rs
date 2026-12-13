//! 会话注册表：为每个浏览器/终端连接分配独立的 `AgentSession` 与工作区。

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use lyco_agent::AgentSession;
use lyco_config::LycoConfig;
use serde::Serialize;

use crate::event::WebEvent;

/// 不透明会话 ID：128 位随机数，十六进制表示，不可猜测。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionId(String);

impl SessionId {
    fn generate() -> Result<Self, WebError> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|err| {
            WebError::Workspace(std::io::Error::other(format!("无法生成会话 ID: {err}")))
        })?;
        let mut id = String::with_capacity(32);
        for byte in bytes {
            use std::fmt::Write as _;
            let _ = write!(id, "{byte:02x}");
        }
        Ok(Self(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 会话错误。未知 ID 与过期会话统一返回 `UnknownSession`，避免泄露存在性。
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("会话不存在或已过期")]
    UnknownSession,
    #[error("会话数已达上限 {0}")]
    Capacity(usize),
    #[error("无法准备会话工作区: {0}")]
    Workspace(#[source] std::io::Error),
    #[error("会话执行失败: {0}")]
    Agent(#[from] lyco_agent::AgentError),
}

/// 单轮执行结果，事件顺序与实际工具调用一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TurnOutcome {
    pub reply: String,
    pub events: Vec<WebEvent>,
    pub turn_count: u32,
}

/// 会话看板条目（不含绝对路径与任何凭据）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub model: String,
    pub created_at_unix_ms: u64,
    pub idle_secs: u64,
    pub turns: u32,
}

struct SessionSlot {
    session: Mutex<AgentSession>,
    created_at: SystemTime,
    last_used: Mutex<SystemTime>,
}

/// 创建并隔离 Web 会话的注册表。
///
/// - 每个会话拥有独立的历史、模型客户端、回滚快照与工作区目录；
/// - 会话 ID 为 128 位随机值，只能通过创建时返回的句柄访问；
/// - 空闲超过 `ttl` 的会话会被 `reap_expired` 回收并删除工作区；
/// - `max_sessions` 限制并发会话数，`0` 表示拒绝所有新会话。
pub struct WebSessionManager {
    root: PathBuf,
    ttl: Duration,
    max_sessions: usize,
    sessions: Mutex<HashMap<SessionId, Arc<SessionSlot>>>,
}

impl WebSessionManager {
    pub fn new(
        root: impl Into<PathBuf>,
        ttl: Duration,
        max_sessions: usize,
    ) -> Result<Self, WebError> {
        let root = root.into();
        create_private_dir(&root)?;
        let root = fs::canonicalize(&root).map_err(WebError::Workspace)?;
        Ok(Self {
            root,
            ttl,
            max_sessions,
            sessions: Mutex::new(HashMap::new()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 为一次新的网页/终端连接创建隔离会话。
    pub fn create_session(
        &self,
        config: LycoConfig,
        api_key: String,
    ) -> Result<SessionId, WebError> {
        if self.max_sessions == 0 {
            return Err(WebError::Capacity(0));
        }
        let id = SessionId::generate()?;
        let workspace = self.root.join(id.as_str()).join("workspace");
        create_private_dir(&workspace)?;

        let session = match AgentSession::start(config, workspace, api_key) {
            Ok(session) => session,
            Err(err) => {
                let _ = self.remove_workspace(id.as_str());
                return Err(WebError::Agent(err));
            }
        };

        let now = SystemTime::now();
        let slot = Arc::new(SessionSlot {
            session: Mutex::new(session),
            created_at: now,
            last_used: Mutex::new(now),
        });

        let mut sessions = self.lock_sessions();
        if sessions.len() >= self.max_sessions {
            drop(sessions);
            let _ = self.remove_workspace(id.as_str());
            return Err(WebError::Capacity(self.max_sessions));
        }
        sessions.insert(id.clone(), slot);
        Ok(id)
    }

    /// 在指定会话中执行一轮完整对话。返回的事件可直接编码为 SSE。
    pub fn send_turn(&self, id: &str, input: &str) -> Result<TurnOutcome, WebError> {
        self.stream_turn(id, input, &mut |_| {})
    }

    /// 执行一轮对话，并在每个事件产生时同步回调 `sink`。
    ///
    /// `sink` 在持有该会话锁期间被调用，因此同一会话内的事件严格有序；
    /// 不同会话使用不同的锁，可以并行执行。HTTP/SSE 适配器通常在这里
    /// 把事件写入 channel，而不是先收集再回放。
    pub fn stream_turn(
        &self,
        id: &str,
        input: &str,
        sink: &mut dyn FnMut(&WebEvent),
    ) -> Result<TurnOutcome, WebError> {
        let slot = self.lookup(id)?;
        self.touch(&slot);

        let mut session = slot
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut events = Vec::new();
        let reply = session.send_turn(input, |event| {
            let event = WebEvent::from(event);
            sink(&event);
            events.push(event);
        })?;
        let turn_count = session.turn_count();
        drop(session);
        self.touch(&slot);

        Ok(TurnOutcome {
            reply,
            events,
            turn_count,
        })
    }

    /// 结束会话并删除其工作区。重复关闭返回 `UnknownSession`。
    pub fn close_session(&self, id: &str) -> Result<(), WebError> {
        let parsed = SessionId(id.to_string());
        let removed = self.lock_sessions().remove(&parsed);
        if removed.is_none() {
            return Err(WebError::UnknownSession);
        }
        self.remove_workspace(id).map_err(WebError::Workspace)
    }

    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        let now = SystemTime::now();
        let sessions = self.lock_sessions();
        let mut summaries: Vec<SessionSummary> = sessions
            .iter()
            .map(|(id, slot)| summarize(id, slot, now))
            .collect();
        summaries.sort_by_key(|summary| (summary.created_at_unix_ms, summary.id.clone()));
        summaries
    }

    /// 读取单个会话的看板信息；未知 ID 返回 `UnknownSession`。
    pub fn session_summary(&self, id: &str) -> Result<SessionSummary, WebError> {
        let slot = self.lookup(id)?;
        Ok(summarize(
            &SessionId(id.to_string()),
            &slot,
            SystemTime::now(),
        ))
    }

    /// 回收空闲超时的会话，返回回收数量。工作区删除失败不会阻断其它会话。
    pub fn reap_expired(&self) -> usize {
        let now = SystemTime::now();
        let expired: Vec<String> = {
            let sessions = self.lock_sessions();
            sessions
                .iter()
                .filter(|(_, slot)| {
                    let idle = now
                        .duration_since(*slot.last_used.lock().unwrap_or_else(|e| e.into_inner()))
                        .unwrap_or_default();
                    idle >= self.ttl
                })
                .map(|(id, _)| id.as_str().to_string())
                .collect()
        };
        let mut reaped = 0;
        for id in expired {
            let parsed = SessionId(id.clone());
            if self.lock_sessions().remove(&parsed).is_some() {
                let _ = self.remove_workspace(&id);
                reaped += 1;
            }
        }
        reaped
    }

    pub fn session_count(&self) -> usize {
        self.lock_sessions().len()
    }

    fn lookup(&self, id: &str) -> Result<Arc<SessionSlot>, WebError> {
        self.lock_sessions()
            .get(&SessionId(id.to_string()))
            .cloned()
            .ok_or(WebError::UnknownSession)
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Arc<SessionSlot>>> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn touch(&self, slot: &SessionSlot) {
        *slot
            .last_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = SystemTime::now();
    }

    fn remove_workspace(&self, id: &str) -> std::io::Result<()> {
        let dir = self.root.join(id);
        let canonical = match fs::canonicalize(&dir) {
            Ok(path) => path,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if canonical == self.root || !canonical.starts_with(&self.root) {
            return Ok(());
        }
        fs::remove_dir_all(canonical)
    }
}

fn summarize(id: &SessionId, slot: &SessionSlot, now: SystemTime) -> SessionSummary {
    let session = slot
        .session
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    SessionSummary {
        id: id.as_str().to_string(),
        model: session.active_model.clone(),
        created_at_unix_ms: unix_ms(slot.created_at),
        idle_secs: now
            .duration_since(*slot.last_used.lock().unwrap_or_else(|e| e.into_inner()))
            .unwrap_or_default()
            .as_secs(),
        turns: session.turn_count(),
    }
}

fn create_private_dir(path: &Path) -> Result<(), WebError> {
    fs::create_dir_all(path).map_err(WebError::Workspace)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(WebError::Workspace)?;
    }
    Ok(())
}

fn unix_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}
