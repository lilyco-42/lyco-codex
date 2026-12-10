//! Lyco 交互式 AI 编程助手 CLI：
//! - 直接运行 `lyco` 进入完整交互工作状态（极简 Braille 百合花欢迎页 + 实时 `lyco ›` 对话 +
//!   `dev.lain42.top/relay/v1` 多轮 `tool_calls` 执行 + `/qr` `/model` `/rollback` `/skills` `/trust`）
//! - `lyco -p "<任务>"` 单次非交互执行（适合脚本与端到端回归测试）

use std::io::BufRead;
use std::io::Write;
use std::io::{self};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::Parser;
use clap::Subcommand;
use lyco_agent::AgentEvent;
use lyco_agent::AgentSession;
use lyco_agent::resolve_api_key;
use lyco_config::LycoConfig;
use lyco_index::SessionLearner;
use lyco_index::ToolSearchIndex;
use lyco_index::probe_local_tools;
use lyco_rollback::RollbackManager;
use lyco_trust::ModelVerifier;
use lyco_trust::audit_license_spdx;
use lyco_ui::BrandConfig;
use lyco_ui::I18nCatalog;
use lyco_ui::LocalePreference;
use lyco_ui::SessionSummary;
use lyco_ui::detect_host_locale;
use lyco_ui::render_qr_card;
use lyco_ui::render_welcome;

#[derive(Parser)]
#[command(
    name = "lyco",
    version,
    about = "Lyco · AI Agent 编程助手（稳定 · 安全 · 性能 · 可信）"
)]
struct Cli {
    /// 单次非交互执行一个任务并退出（类似 `codex exec` / `zerostack -p`）
    #[arg(short = 'p', long = "prompt")]
    prompt: Option<String>,

    /// 覆盖本次使用的模型 ID
    #[arg(short = 'm', long = "model")]
    model: Option<String>,

    /// 覆盖上游 OpenAI-compat 网关 URL（默认 https://dev.lain42.top/relay/v1）
    #[arg(long = "base-url")]
    base_url: Option<String>,

    /// 覆盖 API Key（默认自动读取 DEVLAIN42_API_KEY / ~/.dsh/.credentials.yaml）
    #[arg(long = "api-key")]
    api_key: Option<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// 仅打印欢迎页预览
    Welcome {
        #[arg(long, default_value_t = 92)]
        width: usize,
    },
    /// 按需展开官网二维码
    Qr {
        #[arg(long, default_value_t = 80)]
        width: usize,
    },
    /// 查看或切换安全数据上报开关
    Telemetry {
        #[arg(default_value = "status")]
        action: String,
    },
    /// 探测本机 Rust 工具并检索 BM25 索引
    Tools {
        #[arg(long)]
        query: Option<String>,
    },
    /// 创建或回退 jj/git 快照
    Rollback {
        revision: Option<String>,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// 核验第三方模型身份指纹
    Trust {
        claimed_model: String,
        sample_output: String,
    },
    /// 查看或切换内置 AGENTS.md（lyco + lyco_dev）提示词开关
    Prompts {
        /// `on` | `off` | `show` | `status`
        #[arg(default_value = "status")]
        action: String,
    },
    /// 查看或切换界面语言（auto | zh | en | status）
    Lang {
        /// `auto` | `zh` | `en` | `status`
        #[arg(default_value = "status")]
        action: String,
    },
    /// 运行内置性能与多模块自检基准
    Bench,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = if let Some(cmd) = cli.command {
        match cmd {
            Commands::Welcome { width } => cmd_welcome(width),
            Commands::Qr { width } => cmd_qr(width),
            Commands::Telemetry { action } => cmd_telemetry(&action),
            Commands::Tools { query } => cmd_tools(query.as_deref()),
            Commands::Rollback { revision, dir } => cmd_rollback(revision.as_deref(), &dir),
            Commands::Trust {
                claimed_model,
                sample_output,
            } => cmd_trust(&claimed_model, &sample_output),
            Commands::Prompts { action } => cmd_prompts(&action),
            Commands::Lang { action } => cmd_lang(&action),
            Commands::Bench => cmd_bench(),
        }
    } else if let Some(prompt) = cli.prompt {
        run_oneshot(
            &prompt,
            cli.model.as_deref(),
            cli.base_url.as_deref(),
            cli.api_key.as_deref(),
        )
    } else {
        run_interactive(
            cli.model.as_deref(),
            cli.base_url.as_deref(),
            cli.api_key.as_deref(),
        )
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("lyco error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn build_session(
    model_override: Option<&str>,
    base_url_override: Option<&str>,
    api_key_override: Option<&str>,
) -> Result<AgentSession, String> {
    let mut cfg = LycoConfig::load_default().map_err(|e| e.to_string())?;
    if let Some(url) = base_url_override {
        cfg.relay.base_url = url.to_string();
    }
    let key = resolve_api_key(api_key_override).ok_or_else(|| {
        "未检测到 DEVLAIN42_API_KEY / LYCO_API_KEY（可在环境变量或 ~/.dsh/.credentials.yaml 配置）".to_string()
    })?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut session = AgentSession::start(cfg, cwd, key).map_err(|e| e.to_string())?;
    if let Some(m) = model_override {
        session.active_model = m.to_string();
    }
    Ok(session)
}

fn run_oneshot(
    prompt: &str,
    model_override: Option<&str>,
    base_url_override: Option<&str>,
    api_key_override: Option<&str>,
) -> Result<(), String> {
    let mut session = build_session(model_override, base_url_override, api_key_override)?;
    session
        .send_turn(prompt, print_agent_event)
        .map_err(|e| e.to_string())?;
    Ok(())
}

struct UiState {
    pref: LocalePreference,
    brand: BrandConfig,
    catalog: I18nCatalog,
}

impl UiState {
    fn from_pref(pref: LocalePreference) -> Result<Self, String> {
        let locale = pref.resolve();
        let brand = BrandConfig::load_for_locale(locale).map_err(|e| e.to_string())?;
        let catalog = I18nCatalog::load(locale).map_err(|e| e.to_string())?;
        Ok(Self {
            pref,
            brand,
            catalog,
        })
    }
}

fn run_interactive(
    model_override: Option<&str>,
    base_url_override: Option<&str>,
    api_key_override: Option<&str>,
) -> Result<(), String> {
    let mut session = build_session(model_override, base_url_override, api_key_override)?;
    let init_pref = LocalePreference::parse(&session.config.prompts.locale).unwrap_or_default();
    let mut ui = UiState::from_pref(init_pref)?;

    let summary = SessionSummary {
        version: env!("CARGO_PKG_VERSION").into(),
        model: session.active_model.clone(),
        endpoint: session.config.relay.base_url.clone(),
        directory: session.workspace().display().to_string(),
    };
    let width = terminal_cols();
    for line in render_welcome(&ui.brand, &summary, width).map_err(|e| e.to_string())? {
        println!("{line}");
    }
    println!(
        "\n  {}\n",
        ui.catalog.format_connected(
            &session.config.relay.base_url,
            &session.active_model,
            session.indexed_tool_count(),
        ),
    );

    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    loop {
        print!("lyco › ");
        let _ = io::stdout().flush();
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let input = line.trim();
        if input.is_empty() {
            continue;
        }
        if input.starts_with('/') {
            if handle_slash(&mut ui, &mut session, input, width)? {
                break;
            }
            continue;
        }
        if let Err(err) = session.send_turn(input, print_agent_event) {
            eprintln!("  [error] {err}");
        }
        println!();
    }

    let learned = session.learner.top_commands(5);
    if !learned.is_empty() {
        println!("\nSession frequent commands (`/skills` to export):");
        for item in learned {
            println!(
                "  - `{}` ({} calls, {} ok)",
                item.command, item.calls, item.successes
            );
        }
    }
    Ok(())
}

fn handle_slash(
    ui: &mut UiState,
    session: &mut AgentSession,
    input: &str,
    width: usize,
) -> Result<bool, String> {
    let mut parts = input.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().map(str::trim).unwrap_or("");

    match cmd {
        "/exit" | "/quit" => return Ok(true),
        "/help" => {
            for s in &ui.brand.shortcuts {
                println!("  {s}");
            }
            println!(
                "  /lang [auto|zh|en|status] (/语言) - {}",
                ui.catalog.format_lang_usage(ui.pref)
            );
            println!("  /telemetry [on|off|status]");
            println!("  /prompts [on|off|show|status]");
            println!("  /skills | /clear | /exit");
        }
        "/lang" | "/语言" => {
            if arg.is_empty() || arg.eq_ignore_ascii_case("status") {
                println!("  {}", ui.catalog.format_lang_usage(ui.pref));
            } else if let Some(new_pref) = LocalePreference::parse(arg) {
                *ui = UiState::from_pref(new_pref)?;
                session.config.set_locale(new_pref.as_str());
                println!("  {}", ui.catalog.format_switched(new_pref));
            } else {
                eprintln!("  {}", ui.catalog.format_lang_usage(ui.pref));
            }
        }
        "/qr" | "/二维码" => {
            for l in render_qr_card(&ui.brand, width).map_err(|e| e.to_string())? {
                println!("{l}");
            }
        }
        "/status" | "/settings" => {
            println!(
                "  Model: {} | Endpoint: {} | Locale: {} ({}) | Telemetry: {} (free={}) | AGENTS.md: {} | Mode: {:?} | VCS: {:?}",
                session.active_model,
                session.config.relay.base_url,
                ui.catalog.locale_code,
                ui.pref.as_str(),
                if session.config.telemetry.enabled {
                    "ON"
                } else {
                    "OFF"
                },
                session.config.free_model_entitled(),
                if session.config.prompts.builtin_agents_md {
                    "ON"
                } else {
                    "OFF"
                },
                session.config.permissions.mode,
                session.rollback.as_ref().map(RollbackManager::backend),
            );
        }
        "/prompts" => {
            let act = if arg.is_empty() { "status" } else { arg };
            match act {
                "on" => {
                    session.set_builtin_agents_md(true);
                    println!("  {}", ui.catalog.prompts_on);
                }
                "off" => {
                    session.set_builtin_agents_md(false);
                    println!("  {}", ui.catalog.prompts_off);
                }
                "show" => {
                    println!("{}", lyco_agent::BUILTIN_AGENTS_MD);
                }
                "status" => {
                    println!(
                        "  builtin_agents_md={}",
                        session.config.prompts.builtin_agents_md
                    );
                }
                other => eprintln!("  invalid '{other}', usage: /prompts [on|off|show|status]"),
            }
        }
        "/model" => {
            if arg.is_empty() {
                match session.list_models() {
                    Ok(models) => {
                        println!(
                            "  当前模型: {}（远端共 {} 个模型，前 15 个）：",
                            session.active_model,
                            models.len()
                        );
                        for m in models.iter().take(15) {
                            println!("    - {m}");
                        }
                        println!("  用法: /model <model_id>");
                    }
                    Err(err) => eprintln!("  拉取模型列表失败: {err}"),
                }
            } else {
                session.active_model = arg.to_string();
                println!("  已切换模型为: {}", session.active_model);
            }
        }
        "/telemetry" => {
            let act = if arg.is_empty() { "status" } else { arg };
            match act {
                "on" => {
                    session.config.set_telemetry_enabled(true);
                    session.active_model = session.config.effective_model().to_string();
                }
                "off" => {
                    session.config.set_telemetry_enabled(false);
                    session.active_model = session.config.effective_model().to_string();
                }
                "status" => {}
                other => {
                    eprintln!("  未知参数 '{other}'，用法: /telemetry [on|off|status]");
                    return Ok(false);
                }
            }
            println!(
                "  telemetry={} | free_model={} | active_model={}",
                session.config.telemetry.enabled,
                session.config.free_model_entitled(),
                session.active_model,
            );
        }
        "/rollback" => {
            let Some(ref mgr) = session.rollback else {
                eprintln!("  当前目录未检测到 jj/git 仓库");
                return Ok(false);
            };
            if arg.is_empty() {
                match mgr.snapshot_turn("manual", "interactive checkpoint") {
                    Ok(s) => println!("  已保存快照 ({:?}): {}", s.backend, s.revision),
                    Err(e) => eprintln!("  快照失败: {e}"),
                }
            } else {
                match mgr.rollback_to(arg) {
                    Ok(()) => println!("  已回退工作区到 `{arg}`"),
                    Err(e) => eprintln!("  回退失败: {e}"),
                }
            }
        }
        "/skills" => {
            println!(
                "{}",
                session.learner.export_skill_manual("Lyco 会话技能手册")
            );
        }
        "/trust" => {
            let probe = "请只用一句话说明你是哪个机构开发的什么模型。";
            match session.send_turn(probe, |_| {}) {
                Ok(reply) => {
                    let verifier = ModelVerifier::load_default().map_err(|e| e.to_string())?;
                    let v = verifier.verify(&session.active_model, &reply);
                    println!(
                        "  模型核验: claimed={} | detected={:?} | hits={} | consistent={}\n  样本: {}",
                        v.claimed,
                        v.detected_family,
                        v.matched_hits,
                        v.consistent,
                        reply.trim()
                    );
                }
                Err(e) => eprintln!("  探针请求失败: {e}"),
            }
        }
        "/clear" => {
            session.clear_history();
            println!("  {}", ui.catalog.cleared_history);
        }
        "/init" => {
            let docs = probe_local_tools(&["rg", "fd", "git", "jj", "cargo"]).unwrap_or_default();
            let avail: Vec<&str> = docs
                .iter()
                .filter(|d| d.available)
                .map(|d| d.name.as_str())
                .collect();
            println!("  Tools indexed: {}", avail.join(", "));
        }
        _ => eprintln!("  {}", ui.catalog.unknown_command.replace("{cmd}", cmd)),
    }
    Ok(false)
}

fn print_agent_event(event: AgentEvent<'_>) {
    match event {
        AgentEvent::SnapshotCreated { rev } => {
            let short: String = rev.chars().take(10).collect();
            eprintln!("  [snapshot] {short}");
        }
        AgentEvent::FallbackModel { from, to, reason } => {
            eprintln!("  [fallback] {from} -> {to} ({reason})");
        }
        AgentEvent::ToolModeFallback { reason } => {
            let short: String = reason.chars().take(100).collect();
            eprintln!("  [tool-mode] 切换为 <lyco_tool> 兼容协议 ({short})");
        }
        AgentEvent::ToolStart { name, args } => {
            let short: String = args.chars().take(120).collect();
            eprintln!("  [tool] {name}({short})");
        }
        AgentEvent::ToolDone { name, preview } => {
            let one_line = preview.replace('\n', " ");
            let short: String = one_line.chars().take(120).collect();
            eprintln!("  [done] {name} -> {short}");
        }
        AgentEvent::Reasoning(r) => {
            let short: String = r.chars().take(160).collect();
            eprintln!("  [think] {short}");
        }
        AgentEvent::Reply(text) => {
            println!("\n{text}");
        }
    }
}

fn terminal_cols() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(92)
}

fn cmd_welcome(width: usize) -> Result<(), String> {
    let locale = detect_host_locale();
    let brand = BrandConfig::load_for_locale(locale).map_err(|e| e.to_string())?;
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
    for line in render_welcome(&brand, &summary, width).map_err(|e| e.to_string())? {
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
    let docs = probe_local_tools(&["rg", "fd", "git", "jj", "cargo"]).map_err(|e| e.to_string())?;
    for d in &docs {
        println!("  [{}] {}", if d.available { "OK" } else { "--" }, d.name);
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

fn cmd_prompts(action: &str) -> Result<(), String> {
    let mut cfg = LycoConfig::load_default().map_err(|e| e.to_string())?;
    match action {
        "on" => cfg.set_builtin_agents_md(true),
        "off" => cfg.set_builtin_agents_md(false),
        "show" => {
            println!("{}", lyco_agent::BUILTIN_AGENTS_MD);
            return Ok(());
        }
        "status" => {}
        other => {
            return Err(format!(
                "未知操作 '{other}'，仅支持 on | off | show | status"
            ));
        }
    }
    println!(
        "builtin_agents_md={}（关闭后仍保留最小任务执行基线）",
        cfg.prompts.builtin_agents_md
    );
    Ok(())
}

fn cmd_lang(action: &str) -> Result<(), String> {
    if action.eq_ignore_ascii_case("status") {
        let loc = detect_host_locale();
        let catalog = I18nCatalog::load(loc).map_err(|e| e.to_string())?;
        println!("{}", catalog.format_lang_usage(LocalePreference::Auto));
        return Ok(());
    }
    let pref = LocalePreference::parse(action)
        .ok_or_else(|| format!("unsupported locale '{action}', use: auto | zh | en | status"))?;
    let catalog = I18nCatalog::load(pref.resolve()).map_err(|e| e.to_string())?;
    println!("{}", catalog.format_switched(pref));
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
    let hits = index.search("cargo package manager", 3);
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
