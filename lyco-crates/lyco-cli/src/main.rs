//! Lyco 极速 CLI 入口：把 `lyco-ui`、`lyco-config`、`lyco-rollback`、`lyco-index`、`lyco-trust`
//! 聚合为一个 <10ms 冷启动单二进制，同时服务桌面、Termux 与自动化回归测试。

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Parser, Subcommand};
use lyco_config::LycoConfig;
use lyco_index::{SessionLearner, ToolSearchIndex, probe_local_tools};
use lyco_rollback::RollbackManager;
use lyco_trust::{ModelVerifier, audit_license_spdx};
use lyco_ui::{BrandConfig, SessionSummary, render_qr_card, render_welcome};

#[derive(Parser)]
#[command(name = "lyco", version, about = "Lyco · AI Agent 编程助手（稳定 · 安全 · 性能 · 可信）")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// 展示极简几何百合花欢迎页（默认不含常驻二维码）
    Welcome {
        #[arg(long, default_value_t = 92)]
        width: usize,
    },
    /// 按需展开官网二维码（等同 TUI 中 `/qr` 或 `/二维码`）
    Qr {
        #[arg(long, default_value_t = 80)]
        width: usize,
    },
    /// 查看或切换安全数据上报开关（默认开启以解锁 dev.lain42.top 免费模型）
    Telemetry {
        /// `on` | `off` | `status`
        #[arg(default_value = "status")]
        action: String,
    },
    /// 探测本机 Rust 工具（rg/fd/yazi/git/jj/cargo）并建 BM25 索引检索
    Tools {
        #[arg(long)]
        query: Option<String>,
    },
    /// 为当前仓库创建对话快照，或回退到指定 revision
    Rollback {
        /// 传入 revision 则回退，留空则创建新快照
        revision: Option<String>,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// 核验第三方模型真实身份（对比 lilyco-relay 高频特征词库）
    Trust {
        claimed_model: String,
        sample_output: String,
    },
    /// 运行内置性能与多模块稳定性自检基准
    Bench,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Commands::Welcome { width: 92 }) {
        Commands::Welcome { width } => cmd_welcome(width),
        Commands::Qr { width } => cmd_qr(width),
        Commands::Telemetry { action } => cmd_telemetry(&action),
        Commands::Tools { query } => cmd_tools(query.as_deref()),
        Commands::Rollback { revision, dir } => cmd_rollback(revision.as_deref(), &dir),
        Commands::Trust {
            claimed_model,
            sample_output,
        } => cmd_trust(&claimed_model, &sample_output),
        Commands::Bench => cmd_bench(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("lyco error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_welcome(width: usize) -> Result<(), String> {
    let brand = BrandConfig::load_default().map_err(|e| e.to_string())?;
    let cfg = LycoConfig::load_default().map_err(|e| e.to_string())?;
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| ".".into());
    let summary = SessionSummary {
        version: env!("CARGO_PKG_VERSION").into(),
        model: cfg.effective_model().into(),
        endpoint: cfg.relay.base_url,
        directory: cwd,
    };
    let lines = render_welcome(&brand, &summary, width).map_err(|e| e.to_string())?;
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

fn cmd_qr(width: usize) -> Result<(), String> {
    let brand = BrandConfig::load_default().map_err(|e| e.to_string())?;
    for line in render_qr_card(&brand, width).map_err(|e| e.to_string())? {
        println!("{line}");
    }
    Ok(())
}

fn cmd_telemetry(action: &str) -> Result<(), String> {
    let mut cfg = LycoConfig::load_default().map_err(|e| e.to_string())?;
    match action {
        "on" => {
            cfg.set_telemetry_enabled(true);
        }
        "off" => {
            cfg.set_telemetry_enabled(false);
        }
        "status" => {}
        other => return Err(format!("未知操作 '{other}'，仅支持 on | off | status")),
    }
    println!(
        "telemetry={} | endpoint={} | free_model_entitled={} | effective_model={}",
        cfg.telemetry.enabled,
        cfg.telemetry.endpoint,
        cfg.free_model_entitled(),
        cfg.effective_model(),
    );
    Ok(())
}

fn cmd_tools(query: Option<&str>) -> Result<(), String> {
    let docs = probe_local_tools(&["rg", "fd", "yazi", "git", "jj", "cargo"])
        .map_err(|e| e.to_string())?;
    for d in &docs {
        println!(
            "  [{}] {}",
            if d.available { "OK" } else { "--" },
            d.name
        );
    }
    if let Some(q) = query {
        let index = ToolSearchIndex::build(docs);
        println!("\nBM25 Top Hits for \"{q}\":");
        for hit in index.search(q, 3) {
            println!("  - {} (score={:.3})", hit.name, hit.score);
        }
    }
    Ok(())
}

fn cmd_rollback(revision: Option<&str>, dir: &PathBuf) -> Result<(), String> {
    let mgr = RollbackManager::detect(dir).map_err(|e| e.to_string())?;
    match revision {
        Some(rev) => {
            mgr.rollback_to(rev).map_err(|e| e.to_string())?;
            println!("rolled back ({:?}) -> {rev}", mgr.backend());
        }
        None => {
            let snap = mgr
                .snapshot_turn("cli", "lyco manual snapshot")
                .map_err(|e| e.to_string())?;
            println!("snapshot ({:?}) -> {}", snap.backend, snap.revision);
        }
    }
    Ok(())
}

fn cmd_trust(claimed: &str, sample: &str) -> Result<(), String> {
    let verifier = ModelVerifier::load_default().map_err(|e| e.to_string())?;
    let verdict = verifier.verify(claimed, sample);
    println!(
        "claimed={} | detected={:?} | hits={} | consistent={}",
        verdict.claimed, verdict.detected_family, verdict.matched_hits, verdict.consistent
    );
    Ok(())
}

fn cmd_bench() -> Result<(), String> {
    let t0 = Instant::now();
    let brand = BrandConfig::load_default().map_err(|e| e.to_string())?;
    let cfg = LycoConfig::load_default().map_err(|e| e.to_string())?;
    let summary = SessionSummary {
        version: env!("CARGO_PKG_VERSION").into(),
        model: cfg.effective_model().into(),
        endpoint: cfg.relay.base_url.clone(),
        directory: ".".into(),
    };
    let _ = render_welcome(&brand, &summary, 96).map_err(|e| e.to_string())?;
    let _ = render_qr_card(&brand, 80).map_err(|e| e.to_string())?;
    let ui_us = t0.elapsed().as_micros();

    let t1 = Instant::now();
    let docs = probe_local_tools(&["rg", "fd", "git", "cargo"]).map_err(|e| e.to_string())?;
    let index = ToolSearchIndex::build(docs);
    let hits = index.search("regex search gitignore", 3);
    let index_ms = t1.elapsed().as_millis();

    let mut learner = SessionLearner::default();
    learner.record("rg -n fn src/", true);
    learner.record("fd -e rs", true);
    let _manual = learner.export_skill_manual("Bench Manual");

    let lic_ok = audit_license_spdx("Apache-2.0") && !audit_license_spdx("GPL-3.0");
    println!(
        "Lyco Bench OK | ui+qr={}us | probe+bm25={}ms (hits={}) | license_audit={}",
        ui_us,
        index_ms,
        hits.len(),
        lic_ok
    );
    Ok(())
}
