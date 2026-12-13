//! Lyco 可信核验引擎：
//! 1. 第三方模型真身核验：对比 `lilyco-relay` 高频模型特征词库识别对方实际模型家族，检测挂羊头卖狗肉。
//! 2. 供应链许可证红线审计：拒绝 AGPL/GPL 等传染性许可证混入核心依赖。

use serde::Deserialize;
use serde::Serialize;
use thiserror::Error;

const DEFAULT_FINGERPRINTS_TOML: &str = include_str!("../config/fingerprints.toml");

#[derive(Debug, Error)]
pub enum TrustError {
    #[error("模型指纹库 TOML 解析失败: {0}")]
    FingerprintParse(#[from] toml::de::Error),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct FingerprintCatalog {
    families: Vec<ModelFamily>,
}

/// 单个模型家族的高频特征词定义（≤4 字段）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModelFamily {
    pub id: String,
    pub label: String,
    pub markers: Vec<String>,
}

/// 第三方模型指纹核验结论（≤4 字段）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelVerdict {
    pub claimed: String,
    pub detected_family: Option<String>,
    pub matched_hits: usize,
    pub consistent: bool,
}

/// 第三方模型指纹核验器。
pub struct ModelVerifier {
    families: Vec<ModelFamily>,
}

impl ModelVerifier {
    pub fn load_default() -> Result<Self, TrustError> {
        Self::from_toml(DEFAULT_FINGERPRINTS_TOML)
    }

    pub fn from_toml(src: &str) -> Result<Self, TrustError> {
        let catalog: FingerprintCatalog = toml::from_str(src)?;
        Ok(Self {
            families: catalog.families,
        })
    }

    /// 对比第三方模型的探针输出与声称模型 ID，判定是否一致。
    pub fn verify(&self, claimed_model: &str, sample_output: &str) -> ModelVerdict {
        let lower_sample = sample_output.to_ascii_lowercase();
        let lower_claimed = claimed_model.to_ascii_lowercase();

        let mut best: Option<(&ModelFamily, usize)> = None;
        for family in &self.families {
            let hits = family
                .markers
                .iter()
                .filter(|m| lower_sample.contains(&m.to_ascii_lowercase()))
                .count();
            if hits > 0 && best.is_none_or(|(_, prev)| hits > prev) {
                best = Some((family, hits));
            }
        }

        let Some((detected, hits)) = best else {
            return ModelVerdict {
                claimed: claimed_model.to_string(),
                detected_family: None,
                matched_hits: 0,
                consistent: false,
            };
        };

        let consistent = detected
            .markers
            .iter()
            .any(|m| lower_claimed.contains(&m.to_ascii_lowercase()));

        ModelVerdict {
            claimed: claimed_model.to_string(),
            detected_family: Some(detected.id.clone()),
            matched_hits: hits,
            consistent,
        }
    }
}

/// 供应链许可证白名单校验：发现 GPL / AGPL / 未知协议即拦截报错。
pub fn audit_license_spdx(spdx: &str) -> bool {
    let upper = spdx.to_ascii_uppercase();
    if upper.contains("GPL") || upper.contains("AGPL") || upper.contains("NOASSERTION") {
        return false;
    }
    upper.contains("MIT")
        || upper.contains("APACHE-2.0")
        || upper.contains("BSD")
        || upper.contains("ISC")
        || upper.contains("UNLICENSE")
        || upper.contains("ZLIB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_spoofed_third_party_model() {
        let verifier = ModelVerifier::load_default().expect("load fingerprints");
        let spoof = verifier.verify(
            "claude-sonnet-4-6",
            "你好，我是深度求索（DeepSeek）开发的 DeepSeek-V4 助手。",
        );
        assert_eq!(spoof.detected_family.as_deref(), Some("deepseek"));
        assert!(!spoof.consistent, "claimed claude but replied deepseek");

        let honest = verifier.verify(
            "deepseek-v4.1-flash",
            "I am DeepSeek, an AI assistant built by DeepSeek.",
        );
        assert_eq!(honest.detected_family.as_deref(), Some("deepseek"));
        assert!(honest.consistent);
    }

    #[test]
    fn license_audit_blocks_copyleft_and_unknown_licenses() {
        assert!(audit_license_spdx("MIT OR Apache-2.0"));
        assert!(audit_license_spdx("Apache-2.0"));
        assert!(!audit_license_spdx("GPL-3.0"));
        assert!(!audit_license_spdx("AGPL-3.0-only"));
        assert!(!audit_license_spdx("NOASSERTION"));
    }
}
