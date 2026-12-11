//! HTTP 错误映射：内部错误不外泄路径、凭据或上游响应细节。

use axum::Json;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use lyco_web::WebError;
use serde_json::json;

/// 可直接转为 HTTP 响应的错误。
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    pub fn capacity(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }
}

impl From<WebError> for ApiError {
    fn from(err: WebError) -> Self {
        match err {
            WebError::UnknownSession => Self {
                status: StatusCode::NOT_FOUND,
                message: "会话不存在或已过期".to_string(),
            },
            WebError::Capacity(max) => Self {
                status: StatusCode::TOO_MANY_REQUESTS,
                message: format!("会话数已达上限 {max}"),
            },
            WebError::Workspace(_) => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: "无法准备会话工作区".to_string(),
            },
            WebError::Agent(_) => Self {
                status: StatusCode::BAD_GATEWAY,
                message: "模型执行失败，请稍后重试".to_string(),
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({
            "error": {
                "status": self.status.as_u16(),
                "message": self.message,
            }
        });
        (
            self.status,
            [(header::CONTENT_TYPE, "application/json")],
            Json(body),
        )
            .into_response()
    }
}

/// 启动或配置 HTTP 适配器时的错误。
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("HTTP 适配器配置无效: {0}")]
    InvalidConfig(&'static str),
    #[error("无法准备会话注册表: {0}")]
    Web(#[from] lyco_web::WebError),
    #[error("无法绑定监听地址: {0}")]
    Bind(#[source] std::io::Error),
    #[error("HTTP 服务异常退出: {0}")]
    Serve(#[source] std::io::Error),
}
