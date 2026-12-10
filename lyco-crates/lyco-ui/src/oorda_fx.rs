//! OORDA 五阶段 Braille 百合花点阵引擎 + 极轻量水墨微雨特效（纯 Rust、零外部依赖）。
//!
//! 内置 22×44 原版百合花点阵（`assets/lily-ink/oorda_braille.txt`），支持解析任意符合
//! `OBSERVE / ORIENT / RESEARCH / DECIDE / ACT` 分段格式的自定义点阵文件。

pub const DEFAULT_BRAILLE_TXT: &str = include_str!("../assets/lily-ink/oorda_braille.txt");
const BRAILLE_BASE: u32 = 0x2800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OordaStage {
    Observe,
    Orient,
    Research,
    Decide,
    Act,
}

impl OordaStage {
    pub const ALL: [Self; 5] = [
        Self::Observe,
        Self::Orient,
        Self::Research,
        Self::Decide,
        Self::Act,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Observe => 0,
            Self::Orient => 1,
            Self::Research => 2,
            Self::Decide => 3,
            Self::Act => 4,
        }
    }

    pub const fn ansi_fg(self) -> &'static str {
        match self {
            Self::Observe => "\x1b[38;2;86;212;221m",
            Self::Orient => "\x1b[38;2;242;201;76m",
            Self::Research => "\x1b[38;2;192;132;252m",
            Self::Decide => "\x1b[38;2;251;146;60m",
            Self::Act => "\x1b[38;2;74;222;128m",
        }
    }

    pub const fn badge_zh(self) -> &'static str {
        match self {
            Self::Observe => "[O·观察]",
            Self::Orient => "[O·定向]",
            Self::Research => "[R·调研]",
            Self::Decide => "[D·决策]",
            Self::Act => "[A·执行]",
        }
    }

    pub const fn trail_zh(self) -> &'static str {
        match self {
            Self::Observe => "O观察",
            Self::Orient => "O定向",
            Self::Research => "R调研",
            Self::Decide => "D决策",
            Self::Act => "A执行",
        }
    }

    pub const fn stage_title_zh(self) -> &'static str {
        match self {
            Self::Observe => "萌芽 · 读取项目上下文",
            Self::Orient => "含苞 · 拆解目标与约束",
            Self::Research => "初绽 · 检索既有方案",
            Self::Decide => "待放 · 确认执行路径",
            Self::Act => "盛放 · 修改代码并验证",
        }
    }

    pub const fn glyphs(self) -> &'static [&'static str] {
        match self {
            Self::Observe => &["·", "∘", "◌"],
            Self::Orient => &["⚘", "✿"],
            Self::Research => &["❀", "✾"],
            Self::Decide => &["❁"],
            Self::Act => &["✽", "✺", "❋"],
        }
    }
}

/// 统一画布的 5 阶段 Braille 点阵集合。
#[derive(Debug, Clone)]
pub struct BrailleStageSet {
    pub width: usize,
    pub height: usize,
    pub anchor_row: f32,
    pub anchor_col: f32,
    pub grids: [Vec<Vec<char>>; 5],
}

impl BrailleStageSet {
    pub fn default_lily() -> Self {
        Self::parse(DEFAULT_BRAILLE_TXT)
    }

    pub fn parse(raw: &str) -> Self {
        let mut buckets: [Vec<Vec<char>>; 5] = Default::default();
        let mut current: Option<usize> = None;
        for line in raw.lines() {
            let trimmed = line.trim();
            match trimmed.to_ascii_uppercase().as_str() {
                "OBSERVE" => {
                    current = Some(0);
                    continue;
                }
                "ORIENT" => {
                    current = Some(1);
                    continue;
                }
                "RESEARCH" => {
                    current = Some(2);
                    continue;
                }
                "DECIDE" => {
                    current = Some(3);
                    continue;
                }
                "ACT" => {
                    current = Some(4);
                    continue;
                }
                _ => {}
            }
            if let Some(idx) = current {
                if trimmed.is_empty() && buckets[idx].is_empty() {
                    continue;
                }
                buckets[idx].push(line.chars().collect());
            }
        }
        // Trim trailing empty separator lines from each section.
        for b in &mut buckets {
            while b.last().is_some_and(|l| l.is_empty()) {
                b.pop();
            }
        }
        let height = buckets.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let width = buckets
            .iter()
            .flat_map(|b| b.iter().map(Vec::len))
            .max()
            .unwrap_or(1)
            .max(1);

        let mut grids: [Vec<Vec<char>>; 5] = Default::default();
        for (idx, lines) in buckets.into_iter().enumerate() {
            let top_pad = height.saturating_sub(lines.len());
            let mut grid = vec![vec!['\u{2800}'; width]; height];
            for (r_idx, row) in lines.into_iter().enumerate() {
                let r = top_pad + r_idx;
                if r >= height {
                    break;
                }
                for (c_idx, ch) in row.into_iter().enumerate() {
                    if c_idx < width {
                        grid[r][c_idx] = ch;
                    }
                }
            }
            grids[idx] = grid;
        }

        // Detect stem anchor from the bottom non-empty row of ACT (or OBSERVE).
        let (anchor_row, anchor_col) = detect_stem_anchor(&grids[4], height, width);
        Self {
            width,
            height,
            anchor_row,
            anchor_col,
            grids,
        }
    }

    pub fn grid(&self, stage: OordaStage) -> &[Vec<char>] {
        &self.grids[stage.index()]
    }
}

fn detect_stem_anchor(grid: &[Vec<char>], height: usize, width: usize) -> (f32, f32) {
    for r in (0..height).rev() {
        let mut cols = Vec::new();
        for (c, &ch) in grid[r].iter().enumerate() {
            if ch != '\u{2800}' && ch != ' ' {
                cols.push(c);
            }
        }
        if !cols.is_empty() {
            let mid = cols[cols.len() / 2];
            return (r as f32, mid as f32);
        }
    }
    ((height.saturating_sub(1)) as f32, (width / 2) as f32)
}

fn braille_mask(ch: char) -> u8 {
    let code = ch as u32;
    if (BRAILLE_BASE..=BRAILLE_BASE + 0xFF).contains(&code) {
        (code - BRAILLE_BASE) as u8
    } else {
        0
    }
}

fn mask_to_braille(mask: u8) -> char {
    char::from_u32(BRAILLE_BASE + u32::from(mask)).unwrap_or('\u{2800}')
}

fn partial_dots(bits: u8, ratio: f32, seed: usize) -> u8 {
    if bits == 0 || ratio <= 0.0 {
        return 0;
    }
    if ratio >= 1.0 {
        return bits;
    }
    let mut keep = 0u8;
    for bit_idx in 0..8u8 {
        let bit = 1u8 << bit_idx;
        if (bits & bit) != 0 {
            let threshold = (((seed + usize::from(bit_idx) * 3) % 8) as f32 + 0.5) / 8.0;
            if ratio >= threshold {
                keep |= bit;
            }
        }
    }
    keep
}

/// Braille dot-level morphing between two unified canvases anchored at the stem.
pub fn morph_grids(
    set: &BrailleStageSet,
    from: OordaStage,
    to: OordaStage,
    progress: f32,
) -> Vec<Vec<char>> {
    let a_grid = set.grid(from);
    let b_grid = set.grid(to);
    let t = progress.clamp(0.0, 1.0);
    if t <= 0.01 {
        return a_grid.to_vec();
    }
    if t >= 0.99 {
        return b_grid.to_vec();
    }
    let max_dist = ((set.height as f32).powi(2) + (set.width as f32 * 0.5).powi(2))
        .sqrt()
        .max(1.0);
    let mut out = vec![vec!['\u{2800}'; set.width]; set.height];
    for r in 0..set.height {
        for c in 0..set.width {
            let a = braille_mask(a_grid[r][c]);
            let b = braille_mask(b_grid[r][c]);
            if a == b {
                out[r][c] = mask_to_braille(a);
                continue;
            }
            let dr = (r as f32) - set.anchor_row;
            let dc = ((c as f32) - set.anchor_col) * 0.55;
            let dist_norm = ((dr * dr + dc * dc).sqrt() / max_dist).clamp(0.0, 1.0);

            let mut mask = a & b;
            let added = b & !a;
            let removed = a & !b;
            let bloom_window = ((t - dist_norm * 0.65) / 0.35).clamp(0.0, 1.0);
            if bloom_window > 0.0 {
                mask |= partial_dots(added, bloom_window, r * set.width + c);
            }
            let fade_window = ((1.0 - t) - (1.0 - dist_norm) * 0.45) / 0.55;
            if fade_window > 0.0 {
                mask |= partial_dots(removed, fade_window.clamp(0.0, 1.0), r * 17 + c);
            }
            out[r][c] = mask_to_braille(mask);
        }
    }
    out
}

/// 极轻量水墨微雨粒子（零 GPL、零依赖），只落在空白 Braille 格上。
#[derive(Debug, Clone)]
pub struct BrailleRain {
    width: usize,
    height: usize,
    drops: Vec<RainDrop>,
}

#[derive(Debug, Clone, Copy)]
struct RainDrop {
    col: usize,
    y: f32,
    speed: f32,
    glyph_idx: usize,
}

const RAIN_GLYPHS: [char; 4] = ['⠁', '⠂', '⠄', '⡀'];

impl BrailleRain {
    pub fn new(width: usize, height: usize, count: usize) -> Self {
        let mut drops = Vec::with_capacity(count);
        for i in 0..count {
            let col = (i * 7 + 3) % width.max(1);
            let y = ((i * 5) % height.max(1)) as f32;
            let speed = 0.18 + ((i % 4) as f32) * 0.07;
            drops.push(RainDrop {
                col,
                y,
                speed,
                glyph_idx: i % RAIN_GLYPHS.len(),
            });
        }
        Self {
            width,
            height,
            drops,
        }
    }

    pub fn step(&mut self, speed_scale: f32) {
        let h = self.height.max(1) as f32;
        for (i, drop) in self.drops.iter_mut().enumerate() {
            drop.y += drop.speed * speed_scale;
            if drop.y >= h {
                drop.y -= h;
                drop.col = (drop.col + 5 + (i % 3)) % self.width.max(1);
                drop.glyph_idx = (drop.glyph_idx + 1) % RAIN_GLYPHS.len();
            }
        }
    }

    pub fn glyph_at(&self, row: usize, col: usize) -> Option<char> {
        for drop in &self.drops {
            if drop.col == col && (drop.y as usize) == row {
                return Some(RAIN_GLYPHS[drop.glyph_idx]);
            }
        }
        None
    }
}

pub fn render_preview_frame(
    set: &BrailleStageSet,
    prev: OordaStage,
    current: OordaStage,
    morph_t: f32,
    tick: usize,
    rain: Option<&BrailleRain>,
) -> String {
    let grid = morph_grids(set, prev, current, morph_t);
    let fg = current.ansi_fg();
    let glyphs = current.glyphs();
    let glyph = glyphs[(tick / 4) % glyphs.len()];

    let mut out = String::with_capacity(8192);
    out.push_str("\x1b[2m┌─ Lyco OORDA × 新版 22×44 百合花点阵预览 ──────────────────────────────────────┐\x1b[0m\n");

    let left_lines: Vec<String> = vec![
        String::new(),
        "  \x1b[1m> /goal 写一个贪吃蛇并验证运行\x1b[0m".to_string(),
        String::new(),
        format!("  \x1b[2m皮肤：\x1b[0mlily-ink (默认内置)"),
        format!(
            "  \x1b[2m阶段：\x1b[0m{fg}\x1b[1m{}\x1b[0m",
            current.stage_title_zh()
        ),
        format!(
            "  \x1b[2m过渡：\x1b[0m{:>3}%",
            (morph_t.clamp(0.0, 1.0) * 100.0) as u32
        ),
        String::new(),
        format!(
            "  \x1b[2m• 统一画布：{}×{}，锚定 ({:.0}, {:.0})\x1b[0m",
            set.height, set.width, set.anchor_row, set.anchor_col
        ),
        "  \x1b[2m• Braille 8-bit 点位平滑绽放\x1b[0m".to_string(),
        "  \x1b[2m• /skin 支持任意自定义皮肤热切\x1b[0m".to_string(),
    ];

    for r in 0..set.height {
        let left = left_lines.get(r).map(String::as_str).unwrap_or("");
        out.push_str(left);
        out.push_str("\x1b[K\x1b[40G");
        for c in 0..set.width {
            let ch = grid[r][c];
            if ch != '\u{2800}' {
                out.push_str(fg);
                out.push(ch);
                out.push_str("\x1b[0m");
            } else if let Some(rain_ch) = rain.and_then(|rn| rn.glyph_at(r, c)) {
                out.push_str("\x1b[2m");
                out.push_str(fg);
                out.push(rain_ch);
                out.push_str("\x1b[0m");
            } else {
                out.push(' ');
            }
        }
        out.push_str("\x1b[K\n");
    }

    let secs = tick / 10;
    out.push_str(&format!(
        "\x1b[K\n{fg}\x1b[1m{glyph} {}\x1b[0m {} \x1b[2m({secs}s • esc 中断)\x1b[0m\x1b[K\n",
        current.badge_zh(),
        current.stage_title_zh()
    ));
    out.push_str("\x1b[2m  └ \x1b[0m");
    for (idx, s) in OordaStage::ALL.iter().copied().enumerate() {
        if idx > 0 {
            out.push_str("\x1b[2m ─ \x1b[0m");
        }
        if s == current {
            out.push_str(&format!("{}\x1b[1m◉ {}\x1b[0m", s.ansi_fg(), s.trail_zh()));
        } else if s.index() < current.index() {
            out.push_str(&format!("{}✓ {}\x1b[0m", s.ansi_fg(), s.trail_zh()));
        } else {
            out.push_str(&format!("\x1b[2m○ {}\x1b[0m", s.trail_zh()));
        }
    }
    out.push_str("\x1b[K\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_lily_parses_all_five_aligned_stages() {
        let set = BrailleStageSet::default_lily();
        assert_eq!(set.height, 22);
        assert_eq!(set.width, 44);
        for stage in OordaStage::ALL {
            let grid = set.grid(stage);
            assert_eq!(grid.len(), 22);
            assert!(grid.iter().all(|r| r.len() == 44));
        }
    }

    #[test]
    fn morph_and_rain_render_cleanly() {
        let set = BrailleStageSet::default_lily();
        let mut rain = BrailleRain::new(set.width, set.height, 14);
        rain.step(1.0);
        let frame = render_preview_frame(
            &set,
            OordaStage::Observe,
            OordaStage::Act,
            0.5,
            10,
            Some(&rain),
        );
        assert!(frame.contains("[A·执行]"));
        assert!(frame.contains("◉ A执行"));
    }
}
