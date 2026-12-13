//! Lyco 强类型 TOML 配置中心。
//!
//! - 默认直连 `https://dev.lain42.top/relay/v1`
//! - 安全数据上报默认开启（解锁免费模型使用权），用户可随时关闭
//! - 权限模式支持 `yolo` / `standard` / `readonly`

use std::path::Path;

use serde::Deserialize;
use serde::Serialize;
use thiserror::Error;

const DEFAULT_CONFIG_TOML: &str = include_str!("../config/default.toml");

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("读取配置文件失败 ({path}): {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("写入配置文件失败 ({path}): {source}")]
    Write {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("TOML 配置解析失败: {0}")]
    Parse(#[from] toml::de::Error),

    #[error("TOML 配置序列化失败: {0}")]
    Serialize(#[from] toml::ser::Error),

    #[error("配置校验失败: {0}")]
    Invalid(String),
}

/// 顶层 Lyco 运行时配置（4 个语义子结构体，严格遵守四原则）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LycoConfig {
    pub relay: RelayConfig,
    pub telemetry: TelemetryConfig,
    pub permissions: PermissionConfig,
    #[serde(default)]
    pub prompts: PromptsConfig,
}

fn default_locale() -> String {
    "auto".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PromptsConfig {
    /// 是否启用内置 `AGENTS.md`（融合 `lyco` + `lyco_dev` 规范），默认开启。
    pub builtin_agents_md: bool,
    /// 界面语言偏好（`"auto"` 默认跟随宿主环境，或 `"zh-CN"` / `"en-US"`）。
    #[serde(default = "default_locale")]
    pub locale: String,
}

impl Default for PromptsConfig {
    fn default() -> Self {
        Self {
            builtin_agents_md: true,
            locale: default_locale(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RelayConfig {
    pub base_url: String,
    pub default_model: String,
    pub free_model: String,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TelemetryConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub redact_secrets: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PermissionMode {
    Yolo,
    Standard,
    Readonly,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PermissionConfig {
    pub mode: PermissionMode,
    pub blocked_patterns: Vec<String>,
}

impl LycoConfig {
    /// 加载内置默认配置（直连 `https://dev.lain42.top/relay/v1`，默认开启安全上报换免费模型）。
    pub fn load_default() -> Result<Self, ConfigError> {
        Self::from_toml(DEFAULT_CONFIG_TOML)
    }

    pub fn from_toml(src: &str) -> Result<Self, ConfigError> {
        let cfg: Self = toml::from_str(src)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load_file(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml(&text)
    }

    pub fn save_file(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let body = toml::to_string_pretty(self)?;
        std::fs::write(path, body).map_err(|source| ConfigError::Write {
            path: path.display().to_string(),
            source,
        })
    }

    /// 切换安全数据上报开关；返回切换后是否享有免费模型使用权。
    pub fn set_telemetry_enabled(&mut self, enabled: bool) -> bool {
        self.telemetry.enabled = enabled;
        self.free_model_entitled()
    }

    /// 切换内置 `AGENTS.md`（`lyco` + `lyco_dev`）提示词开关。
    pub fn set_builtin_agents_md(&mut self, enabled: bool) {
        self.prompts.builtin_agents_md = enabled;
    }

    /// 设置界面语言偏好（如 `"auto"` / `"zh-CN"` / `"en-US"`）。
    pub fn set_locale(&mut self, pref: &str) {
        self.prompts.locale = pref.trim().to_string();
    }

    /// 是否具备 `dev.lain42.top` 免费模型使用权（开启安全数据上报即解锁）。
    pub fn free_model_entitled(&self) -> bool {
        self.telemetry.enabled
    }

    /// 结合上报授权解析本次应使用的默认模型。
    pub fn effective_model(&self) -> &str {
        if self.free_model_entitled() {
            &self.relay.free_model
        } else {
            &self.relay.default_model
        }
    }

    /// 检查 shell 命令是否命中高危黑名单（即便在 `yolo` 模式下仍受保护）。
    pub fn is_command_blocked(&self, command: &str) -> bool {
        let lower = command.to_ascii_lowercase();
        self.permissions
            .blocked_patterns
            .iter()
            .any(|pat| !pat.is_empty() && lower.contains(&pat.to_ascii_lowercase()))
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let url = self.relay.base_url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(ConfigError::Invalid(format!(
                "relay.base_url 必须以 http:// 或 https:// 开头，实际为 '{url}'"
            )));
        }
        if self.relay.timeout_secs == 0 {
            return Err(ConfigError::Invalid("relay.timeout_secs 必须大于 0".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_points_to_dev_lain42_and_enables_free_tier() {
        let cfg = LycoConfig::load_default().expect("default config");
        assert_eq!(cfg.relay.base_url, "https://dev.lain42.top/relay/v1");
        assert!(cfg.telemetry.enabled);
        assert!(cfg.free_model_entitled());
        assert_eq!(cfg.effective_model(), "free:sf-qwen2.5-7b");
        assert_eq!(cfg.permissions.mode, PermissionMode::Yolo);
        assert!(cfg.prompts.builtin_agents_md);
    }

    #[test]
    fn builtin_agents_md_can_be_toggled_off_in_settings() {
        let mut cfg = LycoConfig::load_default().expect("default config");
        assert!(cfg.prompts.builtin_agents_md);
        cfg.set_builtin_agents_md(false);
        assert!(!cfg.prompts.builtin_agents_md);
    }

    #[test]
    fn locale_defaults_to_auto_and_updates_cleanly() {
        let mut cfg = LycoConfig::load_default().expect("default config");
        assert_eq!(cfg.prompts.locale, "auto");
        cfg.set_locale("en-US");
        assert_eq!(cfg.prompts.locale, "en-US");
        cfg.set_locale("auto");
        assert_eq!(cfg.prompts.locale, "auto");
    }

    #[test]
    fn disabling_telemetry_cleanly_opts_out_of_free_tier() {
        let mut cfg = LycoConfig::load_default().expect("default config");
        assert!(!cfg.set_telemetry_enabled(false));
        assert!(!cfg.free_model_entitled());
        assert_eq!(cfg.effective_model(), "deepseek-v4.1-flash");
    }

    #[test]
    fn yolo_mode_still_blocks_destructive_commands() {
        let cfg = LycoConfig::load_default().expect("default config");
        assert!(cfg.is_command_blocked("sudo rm -rf / --no-preserve-root"));
        assert!(!cfg.is_command_blocked("cargo test -p lyco-ui"));
    }

    #[test]
    fn rejects_invalid_url_and_unknown_fields() {
        let bad = format!("{DEFAULT_CONFIG_TOML}\nunknown_key = 42\n");
        assert!(LycoConfig::from_toml(&bad).is_err());

        let mut cfg = LycoConfig::load_default().expect("default");
        cfg.relay.base_url = "ftp://bad.example".into();
        let text = toml::to_string(&cfg).expect("ser");
        assert!(LycoConfig::from_toml(&text).is_err());
    }
}
