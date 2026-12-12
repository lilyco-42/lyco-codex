//! 外置品牌配置加载器（`config/brand.toml`）。

use serde::Deserialize;

use crate::UiError;
use crate::i18n::I18nCatalog;
use crate::i18n::Locale;

const DEFAULT_BRAND_TOML: &str = include_str!("../config/brand.toml");

/// DTO：与 `config/brand.toml` 字段 1:1 对应的强类型配置，拒绝未知字段。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BrandConfig {
    pub name: String,
    pub subtitle: String,
    pub pillars: Vec<String>,
    pub website_url: String,
    pub website_label: String,
    pub default_endpoint: String,
    pub shortcuts: Vec<String>,
}

impl BrandConfig {
    /// 加载内置默认品牌配置（编译期嵌入 `config/brand.toml`）。
    pub fn load_default() -> Result<Self, UiError> {
        Self::from_toml(DEFAULT_BRAND_TOML)
    }

    /// 按指定语言加载品牌配置（用对应语言的 `I18nCatalog` 覆盖副标题、核心价值与快捷提示）。
    pub fn load_for_locale(locale: Locale) -> Result<Self, UiError> {
        let mut brand = Self::load_default()?;
        let catalog = I18nCatalog::load(locale)?;
        brand.subtitle = catalog.subtitle;
        brand.pillars = catalog.pillars;
        brand.shortcuts = catalog.shortcuts;
        Ok(brand)
    }

    /// 从任意 TOML 文本解析品牌配置。
    pub fn from_toml(src: &str) -> Result<Self, UiError> {
        Ok(toml::from_str(src)?)
    }

    /// 格式化四大核心价值为单行建筑间隔串（如 `稳定 · 安全 · 性能 · 可信`）。
    pub fn pillars_line(&self) -> String {
        self.pillars.join(" · ")
    }

    /// 格式化底部快捷指令提示。
    pub fn shortcuts_line(&self) -> String {
        self.shortcuts.join("   ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_brand_toml_parses_cleanly() {
        let brand = BrandConfig::load_default().expect("valid default brand.toml");
        assert_eq!(brand.name, "LYCO");
        assert_eq!(brand.pillars_line(), "稳定 · 安全 · 性能 · 可信");
        assert_eq!(brand.default_endpoint, "https://dev.lain42.top/relay/v1");
    }

    #[test]
    fn rejects_unknown_brand_field() {
        let bad = format!("{DEFAULT_BRAND_TOML}\nrogue = 1\n");
        assert!(BrandConfig::from_toml(&bad).is_err());
    }
}
