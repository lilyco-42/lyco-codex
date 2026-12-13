//! 多语言（i18n）外置词条加载、宿主语言自动识别与显式切换模块。
//!
//! 遵循 `/lyco_dev` 跨端多语言硬线：
//! - 默认跟随宿主环境语言（`LYCO_LANG` → `LC_ALL` → `LC_MESSAGES` → `LANG`）；
//! - 支持显式切换（`zh` / `en`）与一键恢复自动跟随（`auto`）；
//! - 全量词条外置在 `config/i18n/{zh-CN,en-US}.toml`，英文模式严格零中文残留。

use std::sync::atomic::AtomicU8;
use std::sync::atomic::Ordering;

use serde::Deserialize;

use crate::UiError;

static RUNTIME_PREF: AtomicU8 = AtomicU8::new(0); // 0=Auto, 1=ZhCn, 2=EnUs

const ZH_CN_TOML: &str = include_str!("../config/i18n/zh-CN.toml");
const EN_US_TOML: &str = include_str!("../config/i18n/en-US.toml");

/// 已解析的实际显示语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    ZhCn,
    EnUs,
}

impl Locale {
    pub fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }
}

/// 用户语言偏好（支持自动跟随宿主或显式锁定）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LocalePreference {
    #[default]
    Auto,
    ZhCn,
    EnUs,
}

impl LocalePreference {
    /// 解析用户输入或配置项（大小写不敏感，兼容 `auto` / `zh` / `zh-CN` / `en` / `en-US`）。
    pub fn parse(raw: &str) -> Option<Self> {
        let norm = raw.trim().to_ascii_lowercase().replace('_', "-");
        match norm.as_str() {
            "" | "auto" | "system" | "default" => Some(Self::Auto),
            "zh" | "zh-cn" | "zh-hans" | "cn" | "chinese" | "中文" => Some(Self::ZhCn),
            "en" | "en-us" | "en-gb" | "english" => Some(Self::EnUs),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }

    /// 结合宿主环境将偏好解析为具体 `Locale`。
    pub fn resolve(self) -> Locale {
        match self {
            Self::Auto => detect_host_locale(),
            Self::ZhCn => Locale::ZhCn,
            Self::EnUs => Locale::EnUs,
        }
    }
}

/// 获取当前进程级运行时语言偏好（默认 `Auto` 跟随宿主环境）。
pub fn runtime_preference() -> LocalePreference {
    match RUNTIME_PREF.load(Ordering::Relaxed) {
        1 => LocalePreference::ZhCn,
        2 => LocalePreference::EnUs,
        _ => LocalePreference::Auto,
    }
}

/// 实时切换当前进程级语言偏好（线程安全、零 `unsafe`，切换后不丢失对话上下文）。
pub fn set_runtime_preference(pref: LocalePreference) {
    let code = match pref {
        LocalePreference::Auto => 0,
        LocalePreference::ZhCn => 1,
        LocalePreference::EnUs => 2,
    };
    RUNTIME_PREF.store(code, Ordering::Relaxed);
}

/// 解析当前生效的显示语言（优先使用运行时偏好，默认自动检测宿主语言）。
pub fn active_locale() -> Locale {
    runtime_preference().resolve()
}

/// 自动检测当前宿主终端语言（`LYCO_LANG` → `LC_ALL` → `LC_MESSAGES` → `LANG`）。
pub fn detect_host_locale() -> Locale {
    for key in ["LYCO_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            if let Some(loc) = parse_env_locale(&val) {
                return loc;
            }
        }
    }
    Locale::EnUs
}

/// 纯函数：从 POSIX locale 字符串（如 `zh_CN.UTF-8`、`en_US.UTF-8`）识别语言。
pub fn parse_env_locale(val: &str) -> Option<Locale> {
    let trimmed = val.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("c")
        || trimmed.eq_ignore_ascii_case("posix")
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("zh") {
        Some(Locale::ZhCn)
    } else if lower.starts_with("en") {
        Some(Locale::EnUs)
    } else {
        Some(Locale::EnUs)
    }
}

/// DTO：外置 `config/i18n/*.toml` 强类型词条表，拒绝未知字段。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct I18nCatalog {
    pub locale_code: String,
    pub locale_name: String,
    pub subtitle: String,
    pub pillars: Vec<String>,
    pub shortcuts: Vec<String>,
    pub connected_banner: String,
    pub lang_switched: String,
    pub lang_usage: String,
    pub provider_usage: String,
    pub provider_switched: String,
    pub provider_list: String,
    pub provider_unknown: String,
    pub prompts_on: String,
    pub prompts_off: String,
    pub cleared_history: String,
    pub unknown_command: String,
}

impl I18nCatalog {
    pub fn load(locale: Locale) -> Result<Self, UiError> {
        let src = match locale {
            Locale::ZhCn => ZH_CN_TOML,
            Locale::EnUs => EN_US_TOML,
        };
        Ok(toml::from_str(src)?)
    }

    pub fn pillars_line(&self) -> String {
        self.pillars.join(" · ")
    }

    pub fn format_connected(&self, endpoint: &str, model: &str, tools: usize) -> String {
        self.connected_banner
            .replace("{endpoint}", endpoint)
            .replace("{model}", model)
            .replace("{tools}", &tools.to_string())
            .replace("{locale}", &self.locale_code)
    }

    pub fn format_switched(&self, mode: LocalePreference) -> String {
        self.lang_switched
            .replace("{locale}", &self.locale_name)
            .replace("{mode}", mode.as_str())
    }

    pub fn format_lang_usage(&self, mode: LocalePreference) -> String {
        self.lang_usage
            .replace("{locale}", &self.locale_code)
            .replace("{mode}", mode.as_str())
    }

    pub fn format_provider_usage(&self, current: &str) -> String {
        self.provider_usage.replace("{provider}", current)
    }

    pub fn format_provider_switched(&self, provider: &str) -> String {
        self.provider_switched.replace("{provider}", provider)
    }

    pub fn format_provider_list(&self, providers: &str) -> String {
        self.provider_list.replace("{providers}", providers)
    }

    pub fn format_provider_unknown(&self, provider: &str) -> String {
        self.provider_unknown.replace("{provider}", provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains_cjk(text: &str) -> bool {
        text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    }

    #[test]
    fn auto_detects_posix_locales_accurately() {
        assert_eq!(parse_env_locale("zh_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(parse_env_locale("zh_TW.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(parse_env_locale("en_US.UTF-8"), Some(Locale::EnUs));
        assert_eq!(parse_env_locale("C"), None);
        assert_eq!(parse_env_locale("POSIX"), None);
    }

    #[test]
    fn parses_explicit_and_auto_preferences() {
        assert_eq!(
            LocalePreference::parse("auto"),
            Some(LocalePreference::Auto)
        );
        assert_eq!(LocalePreference::parse("zh"), Some(LocalePreference::ZhCn));
        assert_eq!(
            LocalePreference::parse("en-US"),
            Some(LocalePreference::EnUs)
        );
        assert_eq!(LocalePreference::parse("fr-bad"), None);
    }

    #[test]
    fn english_catalog_has_zero_chinese_leakage() {
        let en = I18nCatalog::load(Locale::EnUs).expect("load en-US");
        assert_eq!(en.locale_code, "en-US");
        assert!(!contains_cjk(&en.subtitle));
        assert!(!contains_cjk(&en.pillars_line()));
        assert!(!contains_cjk(&en.connected_banner));
        assert!(!contains_cjk(&en.lang_switched));
        assert!(!contains_cjk(&en.prompts_on));
        assert!(!contains_cjk(&en.prompts_off));
        for s in &en.shortcuts {
            assert!(!contains_cjk(s), "CJK leaked into en-US shortcut: {s}");
        }
    }

    #[test]
    fn chinese_catalog_loads_complete_bilingual_fields() {
        let zh = I18nCatalog::load(Locale::ZhCn).expect("load zh-CN");
        assert_eq!(zh.locale_code, "zh-CN");
        assert_eq!(zh.pillars_line(), "稳定 · 安全 · 性能 · 可信");
        assert!(zh.shortcuts.iter().any(|s| s.contains("/lang")));
    }
}
