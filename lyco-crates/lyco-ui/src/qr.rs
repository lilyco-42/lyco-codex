//! 终端官网 QR Code 渲染器（基于 `qrcode 0.15.0` MIT/Apache-2.0）。
//!
//! 采用 Unicode `Dense1x2` 半块（`▀▄█ `）编码，21×21 标准版本仅占 11 行终端高度，
//! 保留最小静区（quiet zone）确保手机相机秒扫识别。

use qrcode::EcLevel;
use qrcode::QrCode;
use qrcode::render::unicode;

use crate::UiError;

/// 二维码渲染选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QrOptions {
    /// 纠错等级（`EcLevel::L` 矩阵最紧凑，适合终端短 URL）。
    pub ec_level: EcLevel,
    /// 是否输出静区（设为 true 提高暗色终端扫码成功率）。
    pub quiet_zone: bool,
    /// 暗色终端默认反转前景色（亮模块做静区底色）。
    pub dark_terminal: bool,
}

impl Default for QrOptions {
    fn default() -> Self {
        Self {
            ec_level: EcLevel::L,
            quiet_zone: true,
            dark_terminal: true,
        }
    }
}

/// 将任意 URL / 文本渲染为多行 Unicode 半块二维码。
pub fn render_qr(payload: &str, options: QrOptions) -> Result<Vec<String>, UiError> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return Err(UiError::EmptyQrPayload);
    }
    let code = QrCode::with_error_correction_level(trimmed.as_bytes(), options.ec_level)
        .map_err(|err| UiError::QrEncode(err.to_string()))?;

    let (dark_ch, light_ch) = if options.dark_terminal {
        (unicode::Dense1x2::Light, unicode::Dense1x2::Dark)
    } else {
        (unicode::Dense1x2::Dark, unicode::Dense1x2::Light)
    };

    let rendered = code
        .render::<unicode::Dense1x2>()
        .dark_color(dark_ch)
        .light_color(light_ch)
        .quiet_zone(options.quiet_zone)
        .build();

    Ok(rendered.lines().map(str::to_string).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn renders_compact_scannable_qr_for_website() {
        let lines = render_qr("https://dev.lain42.top", QrOptions::default())
            .expect("encode dev.lain42.top");
        // 22 字节 URL 对应 QR Version 2 (25×25) + 标准 4 模块静区 = 33×33 → 半块 17 行
        assert!(
            lines.len() >= 11 && lines.len() <= 18,
            "rows={}",
            lines.len()
        );
        let expected_w = lines[0].width();
        assert!(expected_w >= 21, "width={expected_w}");
        for line in &lines {
            assert_eq!(line.width(), expected_w, "QR rows must be rectangular");
        }
    }

    #[test]
    fn rejects_empty_qr_payload() {
        assert!(matches!(
            render_qr("   ", QrOptions::default()),
            Err(UiError::EmptyQrPayload)
        ));
    }
}
