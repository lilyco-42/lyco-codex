//! OORDA finite-state tracker and pluggable Skin Pack engine for the Lyco TUI.
//!
//! Built-in skins:
//! - `lily-ink` (default): 22×44 Braille Lily backdrop + OORDA 5-stage morph + gentle ink-wash rain
//! - `lily-pure`: 22×44 Braille Lily backdrop without rain, clean emerald/silver accents
//! - `minimal`: compact OORDA status bar & trail only (no backdrop)
//!
//! Custom skins can be dropped into `$LYCO_HOME/skins/<name>/` (default `~/.lyco/skins/<name>/`)
//! containing `skin.toml` and optional `oorda_braille.txt`, then switched live with `/skin <name>`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::RwLock;
use std::time::Duration;
use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Modifier;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use serde::Deserialize;
use unicode_width::UnicodeWidthStr;

use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;

const DEFAULT_BRAILLE_TXT: &str = include_str!("../assets/skins/lily-ink/oorda_braille.txt");
const MORPH_DURATION_MS: f32 = 520.0;
const MIN_BACKDROP_WIDTH: u16 = 56;
const MIN_BACKDROP_HEIGHT: u16 = 7;
const MIN_MASCOT_WIDTH: u16 = 48;
const FRAME_INTERVAL_MS: u128 = 450;
const BRAILLE_BASE: u32 = 0x2800;
const RAIN_GLYPHS: [char; 4] = ['⠁', '⠂', '⠄', '⡀'];

/// Deterministic OORDA control-flow stages driven by real runtime events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum OordaStage {
    Observe,
    Orient,
    Research,
    Decide,
    Act,
}

impl OordaStage {
    pub(crate) const ALL: [Self; 5] = [
        Self::Observe,
        Self::Orient,
        Self::Research,
        Self::Decide,
        Self::Act,
    ];

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Observe => 0,
            Self::Orient => 1,
            Self::Research => 2,
            Self::Decide => 3,
            Self::Act => 4,
        }
    }

    pub(crate) const fn bit(self) -> u8 {
        1u8 << self.index()
    }

    pub(crate) fn color(self) -> Color {
        active_skin_color(self)
    }

    pub(crate) const fn default_color(self) -> Color {
        match self {
            Self::Observe => Color::Rgb(86, 212, 221),
            Self::Orient => Color::Rgb(242, 201, 76),
            Self::Research => Color::Rgb(192, 132, 252),
            Self::Decide => Color::Rgb(251, 146, 60),
            Self::Act => Color::Rgb(74, 222, 128),
        }
    }

    pub(crate) const fn badge(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::Observe => "[O·观察]",
                Self::Orient => "[O·定向]",
                Self::Research => "[R·调研]",
                Self::Decide => "[D·决策]",
                Self::Act => "[A·执行]",
            }
        } else {
            match self {
                Self::Observe => "[O·Observe]",
                Self::Orient => "[O·Orient]",
                Self::Research => "[R·Research]",
                Self::Decide => "[D·Decide]",
                Self::Act => "[A·Act]",
            }
        }
    }

    pub(crate) const fn trail_label(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::Observe => "O观察",
                Self::Orient => "O定向",
                Self::Research => "R调研",
                Self::Decide => "D决策",
                Self::Act => "A执行",
            }
        } else {
            match self {
                Self::Observe => "Observe",
                Self::Orient => "Orient",
                Self::Research => "Research",
                Self::Decide => "Decide",
                Self::Act => "Act",
            }
        }
    }

    /// Classify a shell command into `Observe` (read-only), `Research` (`gh`), or `Act`.
    pub(crate) fn classify_shell_command(command: &str) -> Self {
        let trimmed = command.trim();
        let inner = strip_shell_wrapper(trimmed);
        let first_word = inner.split_whitespace().next().unwrap_or("");
        let is_read_only_cmd = matches!(
            first_word,
            "ls" | "ll"
                | "cat"
                | "head"
                | "tail"
                | "rg"
                | "grep"
                | "egrep"
                | "fgrep"
                | "find"
                | "fd"
                | "tree"
                | "wc"
                | "stat"
                | "file"
                | "which"
                | "pwd"
                | "env"
                | "ps"
                | "du"
                | "df"
        );
        let is_read_only_git = first_word == "git"
            && matches!(
                inner.split_whitespace().nth(1).unwrap_or(""),
                "status" | "diff" | "log" | "show" | "branch" | "rev-parse" | "ls-files"
            );
        let is_read_only_gh = first_word == "gh"
            && matches!(
                inner.split_whitespace().nth(1).unwrap_or(""),
                "search" | "api" | "repo" | "pr" | "issue"
            );
        if is_read_only_gh {
            Self::Research
        } else if is_read_only_cmd || is_read_only_git {
            Self::Observe
        } else {
            Self::Act
        }
    }
}

fn strip_shell_wrapper(cmd: &str) -> &str {
    for prefix in [
        "bash -lc ",
        "bash -c ",
        "sh -lc ",
        "sh -c ",
        "zsh -lc ",
        "zsh -c ",
    ] {
        if let Some(rest) = cmd.strip_prefix(prefix) {
            return rest.trim().trim_matches('"').trim_matches('\'').trim();
        }
    }
    cmd
}

/// Tracks the current OORDA stage, visited stages, and smooth morph transition clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OordaTracker {
    current: OordaStage,
    previous: Option<OordaStage>,
    transitioned_at: Instant,
    visited_mask: u8,
}

impl Default for OordaTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl OordaTracker {
    pub(crate) fn new() -> Self {
        // Start idle at Observe: no stage has actually been visited yet.
        // The status bar must not claim "✓ Observe → ◉ Orient" before any
        // observation command has run. Real events advance the stage:
        //   - read-only shell commands stay/advance to Observe
        //   - model reasoning/planning advances to Orient
        //   - web/MCP/gh searches advance to Research
        //   - approval prompts advance to Decide
        //   - patches/writes/tests advance to Act
        Self {
            current: OordaStage::Observe,
            previous: None,
            transitioned_at: Instant::now(),
            visited_mask: 0,
        }
    }

    pub(crate) fn transition(&mut self, stage: OordaStage) {
        if self.current != stage {
            // Leaving a stage means it was actually visited (an Observe command
            // ran, planning happened, etc.). Mark it so the trail shows ✓ instead
            // of leaving it as ○ after we move on.
            self.visited_mask |= self.current.bit();
            self.previous = Some(self.current);
            self.current = stage;
            self.transitioned_at = Instant::now();
        }
        self.visited_mask |= stage.bit();
    }

    pub(crate) const fn current(self) -> OordaStage {
        self.current
    }

    pub(crate) const fn previous(self) -> Option<OordaStage> {
        self.previous
    }

    pub(crate) fn morph_progress(self, now: Instant) -> f32 {
        let elapsed_ms = now
            .saturating_duration_since(self.transitioned_at)
            .as_millis() as f32;
        (elapsed_ms / MORPH_DURATION_MS).clamp(0.0, 1.0)
    }

    pub(crate) const fn is_visited(self, stage: OordaStage) -> bool {
        (self.visited_mask & stage.bit()) != 0
    }

    /// Build a compact single-line OORDA progress trail:
    /// `  └ ✓ O观察 ─ ◉ O定向 ─ ○ R调研 ─ ○ D决策 ─ ○ A执行`
    pub(crate) fn trail_line(self, is_zh: bool) -> Line<'static> {
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(16);
        spans.push("  └ ".dim());
        for (idx, stage) in OordaStage::ALL.iter().copied().enumerate() {
            if idx > 0 {
                spans.push(" ─ ".dim());
            }
            let label = stage.trail_label(is_zh);
            let color = stage.color();
            if stage == self.current {
                spans.push(Span::styled(
                    format!("◉ {label}"),
                    Style::default().fg(color).bold(),
                ));
            } else if self.is_visited(stage) {
                spans.push(Span::styled(
                    format!("✓ {label}"),
                    Style::default().fg(color),
                ));
            } else {
                spans.push(format!("○ {label}").dim());
            }
        }
        Line::from(spans)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BrailleStageSet {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) anchor_row: f32,
    pub(crate) anchor_col: f32,
    pub(crate) grids: [Vec<Vec<char>>; 5],
}

impl BrailleStageSet {
    pub(crate) fn default_lily() -> Self {
        Self::parse(DEFAULT_BRAILLE_TXT)
    }

    pub(crate) fn parse(raw: &str) -> Self {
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
        let (anchor_row, anchor_col) = detect_stem_anchor(&grids[4], height, width);
        Self {
            width,
            height,
            anchor_row,
            anchor_col,
            grids,
        }
    }

    pub(crate) fn grid(&self, stage: OordaStage) -> &[Vec<char>] {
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

pub(crate) fn morph_braille_grids(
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

#[derive(Debug, Clone, Deserialize, Default)]
struct SkinColorsToml {
    observe: Option<String>,
    orient: Option<String>,
    research: Option<String>,
    decide: Option<String>,
    act: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct SkinGlyphsToml {
    observe: Option<Vec<String>>,
    orient: Option<Vec<String>>,
    research: Option<Vec<String>>,
    decide: Option<Vec<String>>,
    act: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
struct SkinToml {
    name: Option<String>,
    description: Option<String>,
    accent_rgb: Option<[u8; 3]>,
    show_backdrop: Option<bool>,
    show_trail: Option<bool>,
    show_rain: Option<bool>,
    show_mascot: Option<bool>,
    #[serde(default)]
    colors: SkinColorsToml,
    #[serde(default)]
    glyphs: SkinGlyphsToml,
}

#[derive(Debug, Clone)]
pub(crate) struct SkinPack {
    id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) accent_rgb: (u8, u8, u8),
    pub(crate) show_backdrop: bool,
    pub(crate) show_trail: bool,
    pub(crate) show_rain: bool,
    pub(crate) show_mascot: bool,
    pub(crate) colors: [Color; 5],
    pub(crate) glyphs: [Vec<String>; 5],
    pub(crate) braille: BrailleStageSet,
}

impl SkinPack {
    pub(crate) fn builtin(name: &str) -> Option<Self> {
        match name {
            "lily-ink" => Some(Self::lily_ink()),
            "lily-pure" => Some(Self::lily_pure()),
            "minimal" => Some(Self::minimal()),
            _ => None,
        }
    }

    pub(crate) fn lily_ink() -> Self {
        Self {
            id: "lily-ink".into(),
            name: "lily-ink".to_string(),
            description: "原版水墨百合 · 22×44 Braille 点阵 + 轻雨".to_string(),
            accent_rgb: (108, 198, 255),
            show_backdrop: true,
            show_trail: true,
            show_rain: true,
            show_mascot: false,
            colors: [
                OordaStage::Observe.default_color(),
                OordaStage::Orient.default_color(),
                OordaStage::Research.default_color(),
                OordaStage::Decide.default_color(),
                OordaStage::Act.default_color(),
            ],
            glyphs: [
                vec!["·".into(), "∘".into(), "◌".into()],
                vec!["⚘".into(), "✿".into()],
                vec!["❀".into(), "✾".into()],
                vec!["❁".into()],
                vec!["✽".into(), "✺".into(), "❋".into()],
            ],
            braille: BrailleStageSet::default_lily(),
        }
    }

    pub(crate) fn lily_pure() -> Self {
        let mut s = Self::lily_ink();
        s.id = "lily-pure".into();
        s.name = "lily-pure".to_string();
        s.description = "纯净素雅百合 · 22×44 Braille 点阵（无雨）".to_string();
        s.accent_rgb = (110, 231, 183);
        s.show_rain = false;
        s
    }

    pub(crate) fn minimal() -> Self {
        let mut s = Self::lily_ink();
        s.id = "minimal".into();
        s.name = "minimal".to_string();
        s.description = "极简专注 · 仅保留左侧 OORDA 状态栏与轨迹条".to_string();
        s.show_backdrop = false;
        s.show_rain = false;
        s
    }

    pub(crate) fn glyph_at(&self, stage: OordaStage, elapsed: Duration, animated: bool) -> &str {
        let list = &self.glyphs[stage.index()];
        if list.is_empty() {
            return "✿";
        }
        if !animated || list.len() == 1 {
            return list[0].as_str();
        }
        let idx = ((elapsed.as_millis() / FRAME_INTERVAL_MS) as usize) % list.len();
        list[idx].as_str()
    }

    fn load_by_name(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.contains(['/', '\\']) || matches!(trimmed, "." | "..") {
            return None;
        }
        // User skin directory overrides built-in skins of the same name.
        if let Some(skins_dir) = skins_root_dir() {
            let dir = skins_dir.join(trimmed);
            if dir.is_dir() {
                let mut pack = Self::builtin(trimmed).unwrap_or_else(Self::lily_ink);
                pack.id = trimmed.to_string();
                pack.name = trimmed.to_string();
                let raw = std::fs::read_to_string(dir.join("skin.toml")).ok()?;
                pack.apply_toml(toml::from_str::<SkinToml>(&raw).ok()?);
                if let Ok(braille_raw) = std::fs::read_to_string(dir.join("oorda_braille.txt"))
                    && !braille_raw.trim().is_empty()
                {
                    pack.braille = BrailleStageSet::parse(&braille_raw);
                }
                return Some(pack);
            }
        }
        Self::builtin(trimmed)
    }

    fn apply_toml(&mut self, t: SkinToml) {
        if let Some(n) = t.name
            && !n.trim().is_empty()
        {
            self.name = n;
        }
        if let Some(d) = t.description {
            self.description = d;
        }
        if let Some([r, g, b]) = t.accent_rgb {
            self.accent_rgb = (r, g, b);
        }
        if let Some(v) = t.show_backdrop {
            self.show_backdrop = v;
        }
        if let Some(v) = t.show_trail {
            self.show_trail = v;
        }
        if let Some(v) = t.show_rain {
            self.show_rain = v;
        }
        if let Some(v) = t.show_mascot {
            self.show_mascot = v;
        }
        let color_opts = [
            t.colors.observe,
            t.colors.orient,
            t.colors.research,
            t.colors.decide,
            t.colors.act,
        ];
        for (idx, opt) in color_opts.into_iter().enumerate() {
            if let Some(hex) = opt
                && let Some(c) = parse_hex_color(&hex)
            {
                self.colors[idx] = c;
            }
        }
        let glyph_opts = [
            t.glyphs.observe,
            t.glyphs.orient,
            t.glyphs.research,
            t.glyphs.decide,
            t.glyphs.act,
        ];
        for (idx, opt) in glyph_opts.into_iter().enumerate() {
            if let Some(list) = opt
                && !list.is_empty()
            {
                self.glyphs[idx] = list;
            }
        }
    }
}

fn parse_hex_color(raw: &str) -> Option<Color> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

fn lyco_home_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("LYCO_HOME")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    if let Ok(dir) = std::env::var("CODEX_HOME")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    dirs::home_dir().map(|h| h.join(".lyco"))
}

pub(crate) fn skins_root_dir() -> Option<PathBuf> {
    lyco_home_dir().map(|h| h.join("skins"))
}

fn active_skin_file() -> Option<PathBuf> {
    lyco_home_dir().map(|h| h.join("active_skin"))
}

fn active_skin_store() -> &'static RwLock<Arc<SkinPack>> {
    static STORE: OnceLock<RwLock<Arc<SkinPack>>> = OnceLock::new();
    STORE.get_or_init(|| {
        let initial = active_skin_file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|name| SkinPack::load_by_name(&name))
            .or_else(|| SkinPack::load_by_name("lily-ink"))
            .unwrap_or_else(SkinPack::lily_ink);
        RwLock::new(Arc::new(initial))
    })
}

pub(crate) fn active_skin_snapshot() -> Arc<SkinPack> {
    active_skin_store()
        .read()
        .map(|g| Arc::clone(&g))
        .unwrap_or_else(|_| Arc::new(SkinPack::lily_ink()))
}

pub(crate) fn active_accent_rgb() -> (u8, u8, u8) {
    active_skin_store()
        .read()
        .map(|g| g.accent_rgb)
        .unwrap_or(crate::style::UI_ACCENT)
}

fn active_skin_color(stage: OordaStage) -> Color {
    active_skin_store()
        .read()
        .map(|g| g.colors[stage.index()])
        .unwrap_or_else(|_| stage.default_color())
}

/// List all available skins (built-in + `$LYCO_HOME/skins/*`) as `(name, description, is_active)`.
pub(crate) fn list_available_skins() -> Vec<(String, String, bool)> {
    let active = active_skin_snapshot();
    let mut names = vec![
        "lily-ink".to_string(),
        "lily-pure".to_string(),
        "minimal".to_string(),
    ];
    if let Some(root) = skins_root_dir()
        && let Ok(entries) = std::fs::read_dir(root)
    {
        for entry in entries.flatten() {
            if entry.path().is_dir()
                && let Some(name) = entry.file_name().to_str()
                && !names.iter().any(|n| n == name)
            {
                names.push(name.to_string());
            }
        }
    }
    names
        .into_iter()
        .filter_map(|name| {
            let pack = SkinPack::load_by_name(&name)?;
            let is_active = pack.id == active.id;
            Some((pack.id, pack.description, is_active))
        })
        .collect()
}

/// Hot-swap the active skin in memory and persist selection to `$LYCO_HOME/active_skin`.
pub(crate) fn switch_active_skin(name: &str) -> Result<SkinPack, String> {
    let Some(pack) = SkinPack::load_by_name(name) else {
        return Err(format!(
            "Skin `{name}` not found. Run `/skin list` or add `~/.lyco/skins/{name}/skin.toml`."
        ));
    };
    let mut guard = active_skin_store()
        .write()
        .map_err(|_| "Could not update the active skin.".to_string())?;
    let path = active_skin_file().ok_or_else(|| "Could not locate the Lyco home.".to_string())?;
    codex_utils_path::write_atomically(&path, &format!("{}\n", pack.id))
        .map_err(|err| format!("Could not save the active skin: {err}"))?;
    *guard = Arc::new(pack.clone());
    Ok(pack)
}

pub(crate) fn is_zh_locale() -> bool {
    lyco_ui::active_locale() == lyco_ui::Locale::ZhCn
}

/// Deterministic, stateless ink-wash Braille rain drop lookup based on wall-clock tick.
fn rain_glyph_at(row: usize, col: usize, width: usize, height: usize, tick: usize) -> Option<char> {
    if width == 0 || height == 0 {
        return None;
    }
    for i in 0..12usize {
        let drop_col = (i * 7 + 3 + (tick / 28) * (i % 3 + 1)) % width;
        if drop_col != col {
            continue;
        }
        let speed = 1 + (i % 3);
        let drop_row = ((i * 5) + (tick * speed) / 5) % height;
        if drop_row == row {
            return Some(RAIN_GLYPHS[(i + tick / 8) % RAIN_GLYPHS.len()]);
        }
    }
    None
}

/// Paint the active skin's Braille backdrop (+ optional ink-wash rain) onto empty background
/// space cells in the bottom-right ambient region of `area`. Never overwrites chat text.
pub(crate) fn render_lily_backdrop(
    area: Rect,
    buf: &mut Buffer,
    tracker: Option<OordaTracker>,
    now: Instant,
) {
    let skin = active_skin_snapshot();
    if !skin.show_backdrop || area.width < MIN_BACKDROP_WIDTH || area.height < MIN_BACKDROP_HEIGHT {
        return;
    }

    let (stage, grid) = match tracker {
        Some(t) => {
            let cur = t.current();
            let grid = if let Some(prev) = t.previous() {
                let progress = t.morph_progress(now);
                if progress < 0.99 {
                    morph_braille_grids(&skin.braille, prev, cur, progress)
                } else {
                    skin.braille.grid(cur).to_vec()
                }
            } else {
                skin.braille.grid(cur).to_vec()
            };
            (cur, grid)
        }
        None => (
            OordaStage::Observe,
            skin.braille.grid(OordaStage::Observe).to_vec(),
        ),
    };

    let art_w = skin.braille.width as u16;
    let art_h = skin.braille.height as i32;
    let origin_x = area.x + area.width.saturating_sub(art_w + 2);
    let bottom_y = i32::from(area.y + area.height) - 2;
    let origin_y = bottom_y - art_h;
    let color = skin.colors[stage.index()];
    let tick = (now.elapsed().as_millis() / 80) as usize
        + (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| (d.as_millis() / 90) as usize));

    for (r, row) in grid.iter().enumerate() {
        let y_i32 = origin_y + r as i32;
        if y_i32 < i32::from(area.y) || y_i32 >= i32::from(area.y + area.height) {
            continue;
        }
        let y = y_i32 as u16;
        for (c, &ch) in row.iter().enumerate() {
            let x = origin_x + c as u16;
            if x < area.x || x >= area.x + area.width {
                continue;
            }
            let glyph = if ch != '\u{2800}' && ch != ' ' {
                Some(ch)
            } else if skin.show_rain {
                rain_glyph_at(r, c, skin.braille.width, skin.braille.height, tick)
            } else {
                None
            };
            if let Some(g) = glyph {
                let cell = &mut buf[(x, y)];
                if cell.symbol() == " " {
                    let mut tmp = [0u8; 4];
                    cell.set_symbol(g.encode_utf8(&mut tmp));
                    cell.set_fg(color);
                    cell.modifier.insert(Modifier::DIM);
                }
            }
        }
    }
}

/// Optional side-by-side compact mascot helper.
#[allow(dead_code)]
pub(crate) fn compose_with_mascot(
    frame: &[String],
    color: Color,
    right_lines: Vec<Line<'static>>,
    total_width: u16,
) -> Vec<Line<'static>> {
    if frame.is_empty() || total_width < MIN_MASCOT_WIDTH {
        return right_lines;
    }
    let art_width = frame
        .iter()
        .map(|l| UnicodeWidthStr::width(l.as_str()))
        .max()
        .unwrap_or(0);
    if art_width == 0 || art_width + 16 >= usize::from(total_width) {
        return right_lines;
    }
    let gap = "  ";
    let pad_blank = " ".repeat(art_width);
    let total_rows = frame.len().max(right_lines.len());
    let mut out = Vec::with_capacity(total_rows);
    for idx in 0..total_rows {
        let mut spans: Vec<Span<'static>> = Vec::new();
        if let Some(art_line) = frame.get(idx) {
            let cur_w = UnicodeWidthStr::width(art_line.as_str());
            let pad = " ".repeat(art_width.saturating_sub(cur_w));
            spans.push(Span::styled(
                format!("{art_line}{pad}"),
                Style::default().fg(color),
            ));
        } else {
            spans.push(Span::raw(pad_blank.clone()));
        }
        spans.push(Span::raw(gap));
        if let Some(rline) = right_lines.get(idx) {
            spans.extend(rline.spans.iter().cloned());
        }
        out.push(truncate_line_with_ellipsis_if_overflow(
            Line::from(spans),
            usize::from(total_width),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_starts_idle_at_observe_with_no_visited_stages() {
        let tracker = OordaTracker::new();
        assert_eq!(tracker.current(), OordaStage::Observe);
        assert_eq!(tracker.previous(), None);
        assert!(!tracker.is_visited(OordaStage::Observe));
        assert!(!tracker.is_visited(OordaStage::Orient));
        let trail = tracker.trail_line(true).to_string();
        assert!(trail.contains("◉ O观察"), "trail was: {trail}");
        assert!(trail.contains("○ O定向"), "trail was: {trail}");
        assert!(
            !trail.contains("✓"),
            "nothing should be pre-completed: {trail}"
        );
    }

    #[test]
    fn tracker_transition_marks_previous_as_visited() {
        let mut tracker = OordaTracker::new();
        tracker.transition(OordaStage::Orient);
        assert_eq!(tracker.current(), OordaStage::Orient);
        assert!(tracker.is_visited(OordaStage::Observe));
        let trail = tracker.trail_line(true).to_string();
        assert!(trail.contains("✓ O观察"), "trail was: {trail}");
        assert!(trail.contains("◉ O定向"), "trail was: {trail}");
    }

    #[test]
    fn default_skin_parses_22x44_braille_stages() {
        let skin = SkinPack::lily_ink();
        assert_eq!(skin.braille.height, 22);
        assert_eq!(skin.braille.width, 44);
        for stage in OordaStage::ALL {
            assert_eq!(skin.braille.grid(stage).len(), 22);
        }
    }

    #[test]
    fn hex_color_parser_works() {
        assert_eq!(parse_hex_color("#4ADE80"), Some(Color::Rgb(74, 222, 128)));
        assert_eq!(parse_hex_color("invalid"), None);
    }

    #[test]
    fn backdrop_never_overwrites_non_empty_chat_cells() {
        let area = Rect::new(0, 0, 100, 30);
        let mut buf = Buffer::empty(area);
        let sample_x = area.width - 20;
        let sample_y = area.height - 8;
        buf[(sample_x, sample_y)].set_symbol("X");
        render_lily_backdrop(area, &mut buf, Some(OordaTracker::new()), Instant::now());
        assert_eq!(buf[(sample_x, sample_y)].symbol(), "X");
    }
}
