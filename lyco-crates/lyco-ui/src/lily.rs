//! 精细线条百合花（Botanical Braille Lily）矢量光栅引擎。
//!
//! 采用 Unicode Braille 盲文点阵（每字符单元 `2×4` 子像素，`U+2800..U+28FF`），
//! 以三次 Bézier 曲线直接绘制 6 片舒展花瓣、花瓣中脉、5 根弧形花蕊与花药、
//! 弯曲花茎以及底部左右两片修长百合叶，呈现出极简、通透、高精度的线稿质感。

/// 百合花画布尺寸（终端列数 × 行数；对应 Braille 点阵分辨率 `cols*2 × rows*4`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LilyCanvas {
    pub cols: usize,
    pub rows: usize,
}

impl LilyCanvas {
    /// 紧凑尺寸（窄屏 / 移动端 Termux）。
    pub const COMPACT: Self = Self { cols: 26, rows: 14 };

    /// 标准居中欢迎页线稿尺寸（84×88 Braille 点阵）。
    pub const ARCHITECTURAL: Self = Self { cols: 42, rows: 22 };

    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols: cols.max(12),
            rows: rows.max(8),
        }
    }
}

/// 渲染风格：
/// - `SignatureArt`：外置精修百合花 Braille 线稿（`config/lily.txt`，标准宽屏首选）
/// - `BrailleLineArt`：参数化三次 Bézier 线稿（窄屏或自定义尺寸自动适配）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LilyStyle {
    SignatureArt,
    BrailleLineArt,
}

const SIGNATURE_LILY: &str = include_str!("../config/lily.txt");

/// 返回外置精修百合花 Braille 线稿（每行按统一最大视觉宽度右补齐，便于精准居中）。
pub fn signature_lily_lines() -> Vec<String> {
    use unicode_width::UnicodeWidthStr;
    let raw: Vec<&str> = SIGNATURE_LILY.lines().collect();
    let max_w = raw.iter().map(|l| l.width()).max().unwrap_or(0);
    raw.into_iter()
        .map(|l| {
            let pad = max_w.saturating_sub(l.width());
            if pad == 0 {
                l.to_string()
            } else {
                format!("{l}{}", " ".repeat(pad))
            }
        })
        .collect()
}

/// 2D 归一化点 `(x, y) ∈ [0.0, 1.0]²`。
#[derive(Debug, Clone, Copy)]
struct Pt(f64, f64);

/// Braille 位图画布（纯内部状态，≤4 字段）。
struct BrailleGrid {
    cols: usize,
    rows: usize,
    dots: Vec<bool>,
}

impl BrailleGrid {
    fn new(cols: usize, rows: usize) -> Self {
        let w = cols * 2;
        let h = rows * 4;
        Self {
            cols,
            rows,
            dots: vec![false; w * h],
        }
    }

    fn width(&self) -> usize {
        self.cols * 2
    }

    fn height(&self) -> usize {
        self.rows * 4
    }

    fn set_px(&mut self, x: isize, y: isize) {
        if x < 0 || y < 0 {
            return;
        }
        let (ux, uy) = (x as usize, y as usize);
        let w = self.width();
        if ux < w && uy < self.height() {
            self.dots[uy * w + ux] = true;
        }
    }

    fn plot_norm(&mut self, p: Pt) {
        let x = (p.0 * (self.width().saturating_sub(1)) as f64).round() as isize;
        let y = (p.1 * (self.height().saturating_sub(1)) as f64).round() as isize;
        self.set_px(x, y);
    }

    /// 采样三次 Bézier 曲线并光栅化为细线；`stipple_step > 1` 时生成点画装饰线。
    fn stroke_cubic(&mut self, pts: [Pt; 4], steps: usize, stipple_step: usize) {
        let step_stride = stipple_step.max(1);
        for i in (0..=steps).step_by(step_stride) {
            let t = (i as f64) / (steps as f64);
            self.plot_norm(eval_cubic(pts, t));
        }
    }

    /// 绘制花药微点（小菱形 2px 点）。
    fn dot_cluster(&mut self, p: Pt) {
        let x = (p.0 * (self.width().saturating_sub(1)) as f64).round() as isize;
        let y = (p.1 * (self.height().saturating_sub(1)) as f64).round() as isize;
        self.set_px(x, y);
        self.set_px(x + 1, y);
        self.set_px(x, y + 1);
    }

    fn to_lines(&self) -> Vec<String> {
        const BIT_MAP: [(usize, usize, u8); 8] = [
            (0, 0, 0x01),
            (0, 1, 0x02),
            (0, 2, 0x04),
            (0, 3, 0x40),
            (1, 0, 0x08),
            (1, 1, 0x10),
            (1, 2, 0x20),
            (1, 3, 0x80),
        ];
        let w = self.width();
        let mut lines = Vec::with_capacity(self.rows);
        for row in 0..self.rows {
            let mut line = String::with_capacity(self.cols * 3);
            for col in 0..self.cols {
                let mut mask = 0u8;
                for (dx, dy, bit) in BIT_MAP {
                    let px = col * 2 + dx;
                    let py = row * 4 + dy;
                    if self.dots[py * w + px] {
                        mask |= bit;
                    }
                }
                let ch = char::from_u32(0x2800 + u32::from(mask)).unwrap_or(' ');
                line.push(ch);
            }
            lines.push(line);
        }
        lines
    }
}

fn eval_cubic(p: [Pt; 4], t: f64) -> Pt {
    let u = 1.0 - t;
    let b0 = u * u * u;
    let b1 = 3.0 * u * u * t;
    let b2 = 3.0 * u * t * t;
    let b3 = t * t * t;
    Pt(
        b0 * p[0].0 + b1 * p[1].0 + b2 * p[2].0 + b3 * p[3].0,
        b0 * p[0].1 + b1 * p[1].1 + b2 * p[2].1 + b3 * p[3].1,
    )
}

/// 将植物线稿百合花渲染为多行 Unicode Braille 字符串。
pub fn render_lily(canvas: LilyCanvas, style: LilyStyle) -> Vec<String> {
    if matches!(style, LilyStyle::SignatureArt) {
        return signature_lily_lines();
    }
    let mut grid = BrailleGrid::new(canvas.cols, canvas.rows);
    draw_petals(&mut grid);
    draw_stamens(&mut grid);
    draw_stem_and_leaves(&mut grid);
    grid.to_lines()
}

/// 6 片舒展百合花瓣（左右双弧轮廓 + 轻盈中脉点线）。
fn draw_petals(g: &mut BrailleGrid) {
    let center = Pt(0.51, 0.44);

    // 1. 顶瓣（微微向左上扬起，带尖端反卷）
    draw_petal(
        g,
        center,
        Pt(0.41, 0.05),
        (Pt(0.36, 0.31), Pt(0.34, 0.14)),
        (Pt(0.56, 0.27), Pt(0.54, 0.10)),
    );

    // 2. 左上舒展大瓣（向左侧优雅外翻）
    draw_petal(
        g,
        center,
        Pt(0.11, 0.29),
        (Pt(0.34, 0.34), Pt(0.18, 0.21)),
        (Pt(0.34, 0.47), Pt(0.20, 0.40)),
    );

    // 3. 右上大瓣（向右上敞开）
    draw_petal(
        g,
        center,
        Pt(0.87, 0.24),
        (Pt(0.57, 0.29), Pt(0.74, 0.16)),
        (Pt(0.68, 0.41), Pt(0.84, 0.35)),
    );

    // 4. 左下垂瓣（微弯向下）
    draw_petal(
        g,
        center,
        Pt(0.25, 0.62),
        (Pt(0.35, 0.47), Pt(0.24, 0.52)),
        (Pt(0.45, 0.57), Pt(0.36, 0.65)),
    );

    // 5. 右下舒展瓣（向右下方垂展）
    draw_petal(
        g,
        center,
        Pt(0.89, 0.57),
        (Pt(0.67, 0.41), Pt(0.85, 0.45)),
        (Pt(0.64, 0.55), Pt(0.80, 0.64)),
    );

    // 6. 底部回折副瓣（托起花心）
    draw_petal(
        g,
        center,
        Pt(0.66, 0.72),
        (Pt(0.51, 0.57), Pt(0.54, 0.68)),
        (Pt(0.62, 0.54), Pt(0.71, 0.62)),
    );
}

fn draw_petal(
    g: &mut BrailleGrid,
    base: Pt,
    tip: Pt,
    left_ctrl: (Pt, Pt),
    right_ctrl: (Pt, Pt),
) {
    // 外轮廓双边（致密实线）
    g.stroke_cubic([base, left_ctrl.0, left_ctrl.1, tip], 90, 1);
    g.stroke_cubic([base, right_ctrl.0, right_ctrl.1, tip], 90, 1);
    // 中心叶脉（稀疏点画线，模拟原图花瓣通透肌理）
    let mid1 = Pt(
        (left_ctrl.0.0 + right_ctrl.0.0) * 0.5,
        (left_ctrl.0.1 + right_ctrl.0.1) * 0.5,
    );
    let mid2 = Pt(
        (left_ctrl.1.0 + right_ctrl.1.0) * 0.5,
        (left_ctrl.1.1 + right_ctrl.1.1) * 0.5,
    );
    g.stroke_cubic([base, mid1, mid2, tip], 72, 3);
}

/// 5 根细长弯曲花蕊 + 顶部花药微点。
fn draw_stamens(g: &mut BrailleGrid) {
    let origin = Pt(0.52, 0.43);
    let stamens: [(Pt, Pt, Pt); 5] = [
        (Pt(0.50, 0.34), Pt(0.49, 0.25), Pt(0.47, 0.20)),
        (Pt(0.53, 0.33), Pt(0.55, 0.24), Pt(0.57, 0.19)),
        (Pt(0.56, 0.35), Pt(0.61, 0.27), Pt(0.65, 0.23)),
        (Pt(0.57, 0.38), Pt(0.65, 0.34), Pt(0.71, 0.31)),
        (Pt(0.56, 0.41), Pt(0.65, 0.41), Pt(0.71, 0.41)),
    ];
    for (c1, c2, tip) in stamens {
        g.stroke_cubic([origin, c1, c2, tip], 48, 2);
        g.dot_cluster(tip);
    }
}

/// 纤细弧形花茎 + 左右两片尖长百合叶。
fn draw_stem_and_leaves(g: &mut BrailleGrid) {
    // 主花茎
    g.stroke_cubic(
        [Pt(0.48, 0.57), Pt(0.42, 0.70), Pt(0.41, 0.84), Pt(0.40, 0.96)],
        70,
        1,
    );

    // 左侧向上扬起的尖叶
    let left_base = Pt(0.40, 0.93);
    let left_tip = Pt(0.11, 0.65);
    g.stroke_cubic(
        [left_base, Pt(0.32, 0.80), Pt(0.22, 0.70), left_tip],
        72,
        1,
    );
    g.stroke_cubic(
        [left_base, Pt(0.24, 0.86), Pt(0.16, 0.77), left_tip],
        72,
        1,
    );
    g.stroke_cubic(
        [left_base, Pt(0.28, 0.83), Pt(0.19, 0.74), left_tip],
        54,
        3,
    );

    // 右侧舒展短叶
    let right_base = Pt(0.43, 0.92);
    let right_tip = Pt(0.74, 0.76);
    g.stroke_cubic(
        [right_base, Pt(0.53, 0.83), Pt(0.64, 0.78), right_tip],
        64,
        1,
    );
    g.stroke_cubic(
        [right_base, Pt(0.56, 0.90), Pt(0.66, 0.84), right_tip],
        64,
        1,
    );
    g.stroke_cubic(
        [right_base, Pt(0.54, 0.86), Pt(0.65, 0.81), right_tip],
        48,
        3,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn braille_lily_matches_exact_dimensions_and_renders_delicate_lines() {
        let lines = render_lily(LilyCanvas::ARCHITECTURAL, LilyStyle::BrailleLineArt);
        assert_eq!(lines.len(), LilyCanvas::ARCHITECTURAL.rows);
        for line in &lines {
            assert_eq!(line.width(), LilyCanvas::ARCHITECTURAL.cols);
        }
        let non_blank: usize = lines
            .iter()
            .flat_map(|l| l.chars())
            .filter(|&c| c != '\u{2800}' && c != ' ')
            .count();
        assert!(non_blank > 120, "expected rich botanical line art, got {non_blank}");
    }

    #[test]
    fn compact_braille_lily_fits_narrow_terminals() {
        let lines = render_lily(LilyCanvas::COMPACT, LilyStyle::BrailleLineArt);
        assert_eq!(lines.len(), LilyCanvas::COMPACT.rows);
        for line in &lines {
            assert_eq!(line.width(), LilyCanvas::COMPACT.cols);
        }
    }
}
