//! Lyco 本机 Rust 工具自探测 + BM25 倒排索引 + 会话命令频率学习器。
//!
//! - 自动探测本机 Rust 工具（`rg`、`fd`、`yazi`、`git`、`jj`、`cargo` 等）并抓取 `--help` 文档
//! - 基于 `bm25 2.3.2`（MIT）建立倒排检索索引，让 Agent 精准命中最佳工具与参数
//! - 统计每次会话的命令调用频次，输出供用户勾选复习的命令清单或导出 `lilyco-relay` 技能手册

use std::collections::BTreeMap;
use std::process::Command;

use bm25::Document;
use bm25::Language;
use bm25::SearchEngine;
use bm25::SearchEngineBuilder;
use serde::Deserialize;
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum IndexError {
    #[error("探测列表不能为空")]
    EmptyToolList,
}

/// 已探测到的单个本机工具文档（≤4 字段）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolDoc {
    pub name: String,
    pub available: bool,
    pub help_excerpt: String,
}

/// BM25 检索命中条目。
#[derive(Debug, Clone, PartialEq)]
pub struct ToolHit {
    pub name: String,
    pub score: f32,
    pub help_excerpt: String,
}

/// 探测一组本机工具（如 `["rg", "fd", "yazi", "git", "jj"]`）并抓取 `--help` 摘要。
pub fn probe_local_tools(names: &[&str]) -> Result<Vec<ToolDoc>, IndexError> {
    if names.is_empty() {
        return Err(IndexError::EmptyToolList);
    }
    let mut docs = Vec::with_capacity(names.len());
    for &name in names {
        let excerpt = fetch_help_text(name);
        docs.push(ToolDoc {
            name: name.to_string(),
            available: excerpt.is_some(),
            help_excerpt: excerpt.unwrap_or_default(),
        });
    }
    Ok(docs)
}

fn fetch_help_text(program: &str) -> Option<String> {
    let output = Command::new(program)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .env("TERM", "dumb")
        .env("NO_COLOR", "1")
        .output()
        .ok()?;
    let combined = if !output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let trimmed = combined.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 截取前 4000 字符，既保留核心子命令/参数又避免单条帮助撑爆索引
    Some(trimmed.chars().take(4000).collect())
}

/// 基于 BM25 的本机工具帮助文档搜索引擎。
pub struct ToolSearchIndex {
    docs: Vec<ToolDoc>,
    engine: SearchEngine<usize>,
}

impl ToolSearchIndex {
    pub fn build(docs: Vec<ToolDoc>) -> Self {
        let available: Vec<ToolDoc> = docs.into_iter().filter(|d| d.available).collect();
        let corpus: Vec<Document<usize>> = available
            .iter()
            .enumerate()
            .map(|(idx, doc)| Document::new(idx, format!("{} {}", doc.name, doc.help_excerpt)))
            .collect();
        let engine =
            SearchEngineBuilder::<usize>::with_documents(Language::English, corpus).build();
        Self {
            docs: available,
            engine,
        }
    }

    /// 按自然语言或关键字检索最匹配的本机工具（Top-K）。
    pub fn search(&self, query: &str, top_k: usize) -> Vec<ToolHit> {
        self.engine
            .search(query, top_k)
            .into_iter()
            .filter_map(|res| {
                let doc = self.docs.get(res.document.id)?;
                Some(ToolHit {
                    name: doc.name.clone(),
                    score: res.score,
                    help_excerpt: doc.help_excerpt.clone(),
                })
            })
            .collect()
    }

    pub fn indexed_count(&self) -> usize {
        self.docs.len()
    }
}

/// 单条命令调用频次统计（≤4 字段）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommandStat {
    pub command: String,
    pub calls: u64,
    pub successes: u64,
    pub selected_for_review: bool,
}

/// 会话命令频率学习器：记录每次命令调用，供会话结束后用户筛选复习或发布技能手册。
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct SessionLearner {
    stats: BTreeMap<String, CommandStat>,
}

impl SessionLearner {
    pub fn record(&mut self, command: &str, succeeded: bool) {
        let normalized = command.trim();
        if normalized.is_empty() {
            return;
        }
        let entry = self
            .stats
            .entry(normalized.to_string())
            .or_insert_with(|| CommandStat {
                command: normalized.to_string(),
                calls: 0,
                successes: 0,
                selected_for_review: true,
            });
        entry.calls += 1;
        if succeeded {
            entry.successes += 1;
        }
    }

    /// 返回按调用次数降序排列的高频命令列表。
    pub fn top_commands(&self, limit: usize) -> Vec<CommandStat> {
        let mut items: Vec<CommandStat> = self.stats.values().cloned().collect();
        items.sort_by(|a, b| {
            b.calls
                .cmp(&a.calls)
                .then_with(|| a.command.cmp(&b.command))
        });
        items.truncate(limit);
        items
    }

    /// 将用户勾选的命令导出为可发布到 `lilyco-relay` 专家技能手册仓库的 Markdown。
    pub fn export_skill_manual(&self, title: &str) -> String {
        let mut out = format!("# {title}\n\n## 高频已验证命令\n\n");
        for item in self.top_commands(20) {
            if item.selected_for_review {
                out.push_str(&format!(
                    "- `{}`（调用 {} 次，成功 {} 次）\n",
                    item.command, item.calls, item.successes
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_real_local_rust_tools_and_ranks_with_bm25() {
        let docs = probe_local_tools(&["cargo", "git", "rg", "nonexistent_lyco_xyz"])
            .expect("probe tools");
        assert!(docs.iter().any(|d| d.name == "cargo" && d.available));
        assert!(docs.iter().any(|d| d.name == "git" && d.available));
        assert!(
            docs.iter()
                .any(|d| d.name == "nonexistent_lyco_xyz" && !d.available)
        );

        let index = ToolSearchIndex::build(docs);
        assert!(index.indexed_count() >= 2);
        let hits = index.search("cargo package manager build test", 2);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].name, "cargo");
    }

    #[test]
    fn session_learner_tracks_frequencies_and_exports_skill_manual() {
        let mut learner = SessionLearner::default();
        learner.record("rg -n TODO src/", true);
        learner.record("rg -n TODO src/", true);
        learner.record("fd -e rs", true);
        learner.record("cargo test", false);

        let top = learner.top_commands(2);
        assert_eq!(top[0].command, "rg -n TODO src/");
        assert_eq!(top[0].calls, 2);

        let md = learner.export_skill_manual("Lyco Rust 检索手册");
        assert!(md.contains("rg -n TODO src/"));
        assert!(md.contains("调用 2 次，成功 2 次"));
    }
}
