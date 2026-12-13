//! Lyco 极简建筑美学欢迎页与按需展开的 `/qr`（`/二维码`）浮层渲染器。
//!
//! 视觉原则（对齐极简终端画布）：
//! - 初始页**无冗余边框、不常驻二维码**：左上角仅展示必要信息，画布中央留白衬托
//!   Braille 线稿百合花（替代 Codex/GPT 圆环）。
//! - 当用户输入 `/qr` 或 `/二维码`（或触发边缘交互）时，按需调用 `render_qr_card` 展开官网二维码。

use unicode_width::UnicodeWidthChar;
use unicode_width::UnicodeWidthStr;

use crate::UiError;
use crate::brand::BrandConfig;
use crate::lily::LilyCanvas;
use crate::lily::LilyStyle;
use crate::lily::render_lily;
use crate::qr::QrOptions;
use crate::qr::render_qr;

/// 会话必要信息摘要（仅 4 字段，严格克制噪音）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub version: String,
    pub model: String,
    pub endpoint: String,
    pub directory: String,
}

/// 欢迎页自适应布局档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WelcomeLayout {
    ArchitecturalWide,
    CompactSingle,
    MinimalNarrow,
}

impl WelcomeLayout {
    pub fn for_width(width: usize) -> Self {
        if width >= 76 {
            Self::ArchitecturalWide
        } else if width >= 52 {
            Self::CompactSingle
        } else {
            Self::MinimalNarrow
        }
    }
}

/// 渲染 Lyco 极简初始欢迎页（左上极简信息 + 居中 Braille 线稿百合，无常驻二维码）。
pub fn render_welcome(
    brand: &BrandConfig,
    summary: &SessionSummary,
    width: usize,
) -> Result<Vec<String>, UiError> {
    let clamped = width.max(36);
    let mut out = Vec::new();

    // 1. 左上角极简必要信息（无厚重盒框）
    out.push(truncate_display(
        &format!(
            ">_ {} (v{})  ·  {}  ·  {}",
            brand.name,
            summary.version,
            brand.subtitle,
            brand.pillars_line(),
        ),
        clamped,
    ));
    out.push(truncate_display(
        &format!(
            "   {}  ·  {}  ·  {}",
            summary.directory,
            summary.model,
            strip_scheme(&summary.endpoint)
        ),
        clamped,
    ));
    out.push(String::new());
    for hint in &brand.shortcuts {
        out.push(truncate_display(hint, clamped));
    }
    out.push(String::new());

    // 2. 居中 Braille 线稿百合花（宽屏直接用精修原稿，窄屏降级参数化线稿）
    let lily = match WelcomeLayout::for_width(clamped) {
        WelcomeLayout::ArchitecturalWide => {
            render_lily(LilyCanvas::ARCHITECTURAL, LilyStyle::SignatureArt)
        }
        WelcomeLayout::CompactSingle => render_lily(LilyCanvas::COMPACT, LilyStyle::BrailleLineArt),
        WelcomeLayout::MinimalNarrow => render_lily(
            LilyCanvas::new(clamped.min(24), 12),
            LilyStyle::BrailleLineArt,
        ),
    };
    for line in lily {
        out.push(center_text(&line, clamped));
    }

    Ok(out)
}

/// 按需展开的官网二维码卡片（用户输入 `/qr` / `/二维码` 或触发边缘交互时展示）。
pub fn render_qr_card(brand: &BrandConfig, width: usize) -> Result<Vec<String>, UiError> {
    let qr_lines = render_qr(&brand.website_url, QrOptions::default())?;
    let qr_w = qr_lines.first().map_or(0, |l| l.width());
    let title = format!("{} · {}", brand.name, brand.website_label);
    let inner_w = qr_w
        .max(title.width())
        .min(width.saturating_sub(4).max(qr_w));

    let mut out = Vec::with_capacity(qr_lines.len() + 4);
    out.push(format!("┌{}┐", "─".repeat(inner_w + 2)));
    out.push(format!("│ {} │", center_text(&title, inner_w)));
    for line in qr_lines {
        out.push(format!("│ {} │", center_text(&line, inner_w)));
    }
    out.push(format!("└{}┘", "─".repeat(inner_w + 2)));
    Ok(out)
}

fn strip_scheme(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
}

fn center_text(text: &str, target_w: usize) -> String {
    let truncated = truncate_display(text, target_w);
    let cur = truncated.width();
    if cur >= target_w {
        return truncated;
    }
    let left = (target_w - cur) / 2;
    let right = target_w - cur - left;
    format!("{}{truncated}{}", " ".repeat(left), " ".repeat(right))
}

fn truncate_display(text: &str, max_w: usize) -> String {
    if text.width() <= max_w {
        return text.to_string();
    }
    if max_w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let limit = max_w.saturating_sub(1);
    for ch in text.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_summary() -> SessionSummary {
        SessionSummary {
            version: "0.1.0".into(),
            model: "deepseek-v4.1-flash".into(),
            endpoint: "https://dev.lain42.top/relay/v1".into(),
            directory: "~/code/lyco-codex".into(),
        }
    }

    #[test]
    fn default_welcome_is_minimal_with_braille_lily_and_no_permanent_qr() {
        let brand = BrandConfig::load_default().expect("brand");
        let lines = render_welcome(&brand, &sample_summary(), 96).expect("render");
        let joined = lines.join("\n");
        assert!(joined.contains("LYCO"));
        assert!(joined.contains("稳定 · 安全 · 性能 · 可信"));
        assert!(joined.contains("/qr"));
        assert!(
            joined
                .chars()
                .any(|c| ('\u{2801}'..='\u{28FF}').contains(&c))
        );
        // 初始页不应常驻厚重半块 QR 矩阵
        assert!(!joined.contains("████████"));
        for line in &lines {
            assert!(line.width() <= 96, "overflow: {}", line.width());
        }
    }

    #[test]
    fn qr_card_renders_on_demand_for_slash_qr() {
        let brand = BrandConfig::load_default().expect("brand");
        let card = render_qr_card(&brand, 80).expect("qr card");
        let joined = card.join("\n");
        assert!(joined.contains("dev.lain42.top"));
        assert!(joined.contains('▀') || joined.contains('▄') || joined.contains('█'));
    }

    #[test]
    fn english_welcome_has_zero_cjk_leakage() {
        let brand = BrandConfig::load_for_locale(crate::Locale::EnUs).expect("en-US brand");
        let lines = render_welcome(&brand, &sample_summary(), 96).expect("render en-US");
        let joined = lines.join("\n");
        assert!(joined.contains("LYCO"));
        assert!(joined.contains("Stable · Secure · Fast · Trusted"));
        assert!(joined.contains("/lang"));
        assert!(
            !joined
                .chars()
                .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
            "CJK leaked into en-US welcome screen:\n{joined}"
        );
    }

    #[test]
    fn responsive_widths_never_overflow() {
        let brand = BrandConfig::load_default().expect("brand");
        for width in [40usize, 58, 76, 96, 120] {
            let lines = render_welcome(&brand, &sample_summary(), width).expect("render");
            for line in &lines {
                assert!(
                    line.width() <= width,
                    "width={width} overflowed: {}",
                    line.width()
                );
            }
        }
    }
}
