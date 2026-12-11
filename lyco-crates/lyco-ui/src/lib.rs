//! Lyco 终端字符渲染内核：
//! - 精细线条百合花（Botanical Braille Lily）矢量光栅引擎
//! - 官网 QR Code（`/qr` 或 `/二维码` 按需展开，Unicode `▀▄█ ` 半块渲染）
//! - 极简建筑美学初始欢迎页（只展示必要信息，三断点自适应）

pub mod brand;
pub mod i18n;
pub mod lily;
pub mod oorda_fx;
pub mod qr;
pub mod welcome;

pub use brand::BrandConfig;
pub use i18n::I18nCatalog;
pub use i18n::Locale;
pub use i18n::LocalePreference;
pub use i18n::active_locale;
pub use i18n::detect_host_locale;
pub use i18n::runtime_preference;
pub use i18n::set_runtime_preference;
pub use lily::LilyCanvas;
pub use lily::LilyStyle;
pub use lily::render_lily;
pub use qr::QrOptions;
pub use qr::render_qr;
pub use welcome::SessionSummary;
pub use welcome::WelcomeLayout;
pub use welcome::render_qr_card;
pub use welcome::render_welcome;

use thiserror::Error;

/// `lyco-ui` 统一结构化错误类型。
#[derive(Debug, Error)]
pub enum UiError {
    #[error("品牌配置 TOML 解析失败: {0}")]
    BrandConfig(#[from] toml::de::Error),

    #[error("二维码内容不能为空")]
    EmptyQrPayload,

    #[error("二维码编码失败: {0}")]
    QrEncode(String),
}
