//! tpf - Token Proxy Filter
//!
//! Tool-agnostic CLI proxy that minimizes LLM token consumption by filtering
//! command output. Works with Claude Code, Gemini CLI, and Codex.
//!
//! Two execution paths:
//! - **External** (`tpf <cmd>`) - direct argv, optional piping via `TPF_PIPE`
//! - **Exec** (`tpf exec '<pipeline>'`) - full shell interpretation via `sh -c`
//!
//! Both paths go through `process_output()` for filtering, tracking, and learn capture.

mod artifacts;
mod capture;
mod cli;
mod config;
mod execution_shaping;
mod filter;
mod guide;
mod starter_recipes;
mod tracking;
mod utils;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::ffi::OsString;
use std::io::IsTerminal;

#[derive(Parser)]
#[command(
    name = "tpf",
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("TPF_BUILD_SHA"), ")"),
    about = "Token Proxy Filter - minimize LLM token consumption",
    after_help = "Run any command through TPF:\n  tpf git status\n  tpf cargo test\n  tpf ls -la\n  tpf read README.md --offset 120 --limit 40 --numbered\n  tpf --raw python3 script.py\n  tpf --passthrough-tty node src/cli.js workflow run ...\n\nSupported: git, cargo, ls, eza, exa, find, tree, and first-class read exploration"
)]
struct Cli {
    #[arg(short, long, global = true)]
    verbose: bool,

    #[arg(
        long,
        global = true,
        help = "Bypass filtering/shaping, inherit stdio directly, and preserve TTY interaction"
    )]
    passthrough_tty: bool,

    #[arg(
        long,
        help = "Bypass output filtering and sampling, emitting raw output unchanged"
    )]
    raw: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Rewrite a command for LLM hook adapters (used by hooks, not users)
    Rewrite {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Show token savings analytics dashboard
    Gain {
        #[arg(long, help = "Filter by project (path or name; no value = current dir)", num_args = 0..=1, default_missing_value = ".")]
        project: Option<String>,
        #[arg(long, help = "Show recent command history")]
        history: bool,
        #[arg(long, help = "Daily breakdown (last 30 days)")]
        daily: bool,
        #[arg(long, help = "Weekly breakdown (last 12 weeks)")]
        weekly: bool,
        #[arg(long, help = "Monthly breakdown (last 12 months)")]
        monthly: bool,
        #[arg(
            long,
            help = "Show all breakdowns (category, filter type, exec time, cumulative, projectxtool)"
        )]
        all: bool,
        #[arg(long, help = "Filter by LLM tool (claude/gemini/codex)")]
        tool: Option<String>,
        #[arg(long, help = "Output format (json)")]
        format: Option<String>,
        #[arg(long, help = "Show top N commands by token spend", num_args = 0..=1, default_missing_value = "10")]
        top: Option<usize>,
    },
    /// Toggle learn mode or review captured data
    Learn {
        /// "on", "off", or omit to toggle interactively
        action: Option<String>,
    },
    /// Install TPF adapters for LLM tools
    Init {
        #[arg(long, help = "Tool to set up (claude/gemini/codex/all)")]
        tool: Option<String>,
    },
    /// Remove TPF adapters
    Uninstall {
        #[arg(long, help = "Tool to remove (claude/gemini/codex/all)")]
        tool: Option<String>,
    },
    /// Analyze tracking data and suggest filter recipes
    Analyze {
        #[arg(long, help = "Use Claude AI to suggest recipes")]
        ai: bool,
        #[arg(long, help = "Save suggested recipes to disk")]
        save: bool,
        #[arg(long, help = "Run command live, show before/after with active recipes")]
        live_test: Option<String>,
        #[arg(long, help = "Test recipes against learn samples (no execution)")]
        dry_run: Option<String>,
        #[arg(long, help = "Filter by command pattern")]
        cmd: Option<String>,
        #[arg(long, help = "Filter by project", num_args = 0..=1, default_missing_value = ".")]
        project: Option<String>,
        #[arg(long, help = "Domain context and guidance for AI recipe generation")]
        prompt: Option<String>,
        #[arg(
            long,
            help = "Claude model to use (e.g. opus, sonnet, claude-opus-4-6)",
            default_value = "opus"
        )]
        model: String,
    },
    /// List active recipes (with --validate to check all regex patterns)
    Recipes {
        #[arg(
            long,
            help = "Validate recipe regex patterns and execution-shaping profile names"
        )]
        validate: bool,
    },
    /// Install a recipe from stdin (used by AI-assisted recipe generation)
    #[command(name = "recipe-install")]
    RecipeInstall {
        #[arg(long, help = "Project name for the recipe file")]
        project: Option<String>,
        #[arg(
            long,
            help = "Output filename (default: derived from project or recipe name)"
        )]
        filename: Option<String>,
    },
    /// Print agent-friendly usage instructions (for LLM consumption)
    Guide,
    /// Filter text from stdin through the recipe pipeline
    Filter {
        #[arg(
            long,
            help = "Original source command for recipe matching (e.g. 'cargo test', 'psql -c ...')"
        )]
        source_cmd: Option<String>,
        #[arg(long, hide = true, help = "Legacy alias for --source-cmd")]
        cmd: Option<String>,
        #[arg(
            long,
            help = "Filtering route label (e.g. stdin, prompt-compress, mcp-read)"
        )]
        route: Option<String>,
        #[arg(
            long,
            help = "Content kind (auto, generic, read, code, doc, json, log, test, structured)"
        )]
        kind: Option<String>,
        #[arg(
            long,
            help = "Exit code associated with the payload",
            default_value_t = 0
        )]
        exit_code: i32,
        #[arg(long, help = "LLM tool for tracking (e.g. phalanx, claude)")]
        tool: Option<String>,
        #[arg(
            long,
            help = "Bypass output filtering and sampling, emitting raw input unchanged"
        )]
        raw: bool,
    },
    /// Retrieve full content for an artifact handle
    Detail {
        #[arg(help = "Artifact handle emitted by tpf detail hints")]
        handle: String,
    },
    /// Read a file through TPF's filtering pipeline
    Read {
        #[arg(help = "Absolute or relative file path to read")]
        file_path: String,
        #[arg(long, help = "Start line number (1-based)", default_value_t = 1)]
        offset: usize,
        #[arg(long, help = "Number of lines to read")]
        limit: Option<usize>,
        #[arg(
            long,
            help = "Read mode metadata (auto, read, code, doc, json, log)",
            default_value = "auto"
        )]
        mode: String,
        #[arg(long, help = "Prefix output with line numbers")]
        numbered: bool,
        #[arg(
            long,
            help = "Bypass recipe filtering and session reread diffing, emitting raw slice unchanged"
        )]
        raw: bool,
        #[arg(long, hide = true, help = "Internal route label for wrappers")]
        route: Option<String>,
        #[arg(long, hide = true, help = "LLM tool for tracking (e.g. claude, codex)")]
        tool: Option<String>,
    },
    /// Quick token savings summary (overall + last hour + last 24h)
    Summary {
        #[arg(long, help = "Filter by LLM tool (claude/gemini/codex)")]
        tool: Option<String>,
        #[arg(long, help = "Filter by project", num_args = 0..=1, default_missing_value = ".")]
        project: Option<String>,
        #[arg(long, help = "Live refresh")]
        watch: bool,
        #[arg(
            long,
            default_value = "10",
            help = "Refresh interval in seconds (use with --watch)"
        )]
        interval: u64,
    },
    /// Run a shell pipeline with TPF filtering and tracking
    Exec {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        args: Vec<String>,
    },
    /// Run any command with TPF filtering and tracking
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

fn main() {
    let cli = Cli::parse();
    let passthrough_tty = cli.passthrough_tty;
    let base_raw = cli.raw || std::env::var("TPF_RAW").unwrap_or_default() == "1";

    let result = match cli.command {
        None => cli::status::run(),
        Some(Commands::Guide) => {
            print!("{}", guide::AGENT_GUIDE);
            Ok(())
        }
        Some(Commands::Rewrite { args }) => {
            let cmd = args.join(" ");
            filter::rewrite::run(&cmd)
        }
        Some(Commands::Gain {
            project,
            history,
            daily,
            weekly,
            monthly,
            all,
            tool,
            format,
            top,
        }) => {
            if let Some(limit) = top {
                run_top(limit, tool, project)
            } else {
                let config = config::Config::load().unwrap_or_default();
                let db_path = config.resolve_db_path();
                tracking::gain::run(
                    &db_path,
                    project.clone(),
                    history || all,
                    daily || all,
                    weekly || all,
                    monthly || all,
                    all,
                    tool,
                    format,
                    config.tracking.history_days,
                )
            }
        }
        Some(Commands::Learn { action }) => handle_learn(action),
        Some(Commands::Analyze {
            ai,
            save,
            live_test,
            dry_run,
            cmd,
            project,
            prompt,
            model,
        }) => cli::analyze::run(ai, save, live_test, dry_run, cmd, project, prompt, model),
        Some(Commands::Recipes { validate }) => {
            let book = filter::recipes::RecipeBook::load();
            book.show(validate);
            if validate {
                let config = config::Config::load().unwrap_or_default();
                let unknown_profiles = config.execution_shaping.unknown_profiles();
                if !unknown_profiles.is_empty() {
                    eprintln!(
                        "tpf: execution_shaping: unknown profile(s) ignored: {}",
                        unknown_profiles.join(", ")
                    );
                }
            }
            Ok(())
        }
        Some(Commands::RecipeInstall { project, filename }) => {
            filter::recipes::install_from_stdin(project, filename)
        }
        Some(Commands::Filter {
            source_cmd,
            cmd,
            route,
            kind,
            exit_code,
            tool,
            raw,
        }) => filter_stdin(
            source_cmd,
            cmd,
            route,
            kind,
            exit_code,
            tool,
            cli.verbose,
            base_raw || raw,
        ),
        Some(Commands::Detail { handle }) => cli::detail::run(handle),
        Some(Commands::Read {
            file_path,
            offset,
            limit,
            mode,
            numbered,
            raw,
            route,
            tool,
        }) => cli::read::run(
            file_path,
            Some(offset),
            limit,
            mode,
            numbered,
            route,
            tool,
            cli.verbose,
            base_raw || raw,
        ),
        Some(Commands::Summary {
            tool,
            project,
            watch,
            interval,
        }) => run_summary(tool, project, watch, interval),
        Some(Commands::Init { tool }) => cli::setup::init(tool),
        Some(Commands::Uninstall { tool }) => cli::setup::uninstall(tool),
        Some(Commands::Exec { args }) => {
            execute_shell_pipeline(args, cli.verbose, passthrough_tty, base_raw)
        }
        Some(Commands::External(args)) => {
            execute_filtered(args, cli.verbose, passthrough_tty, base_raw)
        }
    };

    if let Err(e) = result {
        eprintln!("tpf: error: {:#}", e);
        std::process::exit(1);
    }
}

fn handle_learn(action: Option<String>) -> Result<()> {
    let learn_display = config::learn_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|| "~/.local/share/tpf/learn/".to_string());
    match action.as_deref() {
        Some("on") => {
            config::Config::set_learn_enabled(true)?;
            println!("Learn mode: {}", colored::Colorize::green("ON"));
            println!("Raw command output will be saved to {}", learn_display);
            Ok(())
        }
        Some("off") => {
            config::Config::set_learn_enabled(false)?;
            println!("Learn mode: {}", colored::Colorize::dimmed("OFF"));
            Ok(())
        }
        Some(other) => {
            anyhow::bail!(
                "Unknown action: '{}'. Use: tpf learn on, tpf learn off, or tpf learn",
                other
            );
        }
        None => {
            // Interactive toggle: space toggles, enter saves
            let config = config::Config::load().unwrap_or_default();
            let current = config.learn.enabled;
            let items = ["ON", "OFF"];
            let default = if current { 0 } else { 1 };

            let selection = dialoguer::Select::new()
                .with_prompt("Learn mode (space to select, enter to save)")
                .items(&items)
                .default(default)
                .interact()?;

            let enabled = selection == 0;
            config::Config::set_learn_enabled(enabled)?;
            if enabled {
                println!("Learn mode: {}", colored::Colorize::green("ON"));
                println!("Raw command output will be saved to {}", learn_display);
            } else {
                println!("Learn mode: {}", colored::Colorize::dimmed("OFF"));
            }
            Ok(())
        }
    }
}

pub(crate) fn should_persist_recovery_artifact(
    raw_stripped: &str,
    filtered: &str,
    filter_type: &str,
) -> bool {
    if raw_stripped.is_empty()
        || filtered.trim_end_matches(['\r', '\n']) == raw_stripped.trim_end_matches(['\r', '\n'])
    {
        return false;
    }
    if filter_type == "passthrough"
        || filter_type.starts_with("passthrough:")
        || filter_type.ends_with(":passthrough")
        || filter_type == "piped"
        || filter_type == "piped:generic"
        || filter_type == "piped:json"
        || filter_type == "generic:light"
    {
        return false;
    }
    if matches!(
        filter_type,
        "generic:summary" | "generic:test" | "generic:error"
    ) {
        return true;
    }
    if filter_type == "stub" {
        return filtered.contains("total lines, showing ");
    }
    if filter_type.starts_with("recipe:") {
        return true;
    }
    false
}

/// Persists raw output into `ArtifactStore` when `tee_capture` did not already
/// create an artifact and `should_persist_recovery_artifact` returns `true`.
/// Returns `(updated_context, stdout_hint_to_append, stderr_hint_to_print)`.
#[allow(clippy::too_many_arguments)]
fn persist_recovery_if_needed(
    mut context: filter::context::FilterContext,
    raw: &str,
    raw_stripped: &str,
    filtered: &str,
    filter_type: &str,
    artifact_kind: &str,
    existing_artifact_handle: Option<&str>,
    max_file_size: usize,
    verbose: bool,
) -> (
    filter::context::FilterContext,
    Option<String>,
    Option<String>,
) {
    if let Some(handle) = existing_artifact_handle {
        context = context.with_artifact_metadata(handle.to_string(), None);
        return (context, None, None);
    }

    if !should_persist_recovery_artifact(raw_stripped, filtered, filter_type) {
        return (context, None, None);
    }

    let Some(store) = artifacts::ArtifactStore::open() else {
        if verbose {
            eprintln!("tpf: artifact store unavailable; skipping detail handle");
        }
        return (context, None, None);
    };

    let req = artifacts::StoreRequest {
        kind: artifact_kind,
        source_cmd: &context.source_cmd,
        content: raw_stripped,
        original_bytes: Some(raw.len()),
        filter_type: Some(filter_type),
        exit_code: Some(context.exit_code),
        session_id: context.session_id.as_deref(),
        parent_handle: None,
        read_path: None,
        read_offset: None,
        read_limit: None,
        read_mode: None,
        content_hash: None,
        max_bytes: Some(max_file_size),
    };

    match store.store_text(req) {
        Ok(meta) => {
            let hint = artifacts::detail_hint(&meta.handle);
            context = context.with_artifact_metadata(meta.handle, None);
            if filter::generic::is_json_payload(filtered) {
                (context, None, Some(hint))
            } else {
                (context, Some(hint), None)
            }
        }
        Err(err) => {
            if verbose {
                eprintln!("tpf: failed to persist recovery artifact: {:#}", err);
            }
            (context, None, None)
        }
    }
}

/// Filter arbitrary text from stdin through the recipe pipeline.
/// Same filter cascade as command output: recipe > stub > generic fallback > passthrough.
#[allow(clippy::too_many_arguments)]
fn filter_stdin(
    source_cmd: Option<String>,
    legacy_cmd: Option<String>,
    route: Option<String>,
    kind: Option<String>,
    exit_code: i32,
    tool: Option<String>,
    verbose: bool,
    raw_mode: bool,
) -> Result<()> {
    use std::io::Read;

    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .context("Failed to read stdin")?;
    if input.is_empty() {
        return Ok(());
    }

    let config = config::Config::load().unwrap_or_default();
    let recipe_book = filter::recipes::RecipeBook::load();
    let source_cmd = source_cmd
        .or(legacy_cmd)
        .unwrap_or_else(|| "filter".to_string());
    let context = filter::context::FilterContext::from_parts(
        &source_cmd,
        route.as_deref().or(Some("stdin")),
        kind.as_deref(),
        exit_code,
        false,
        false,
        tool.clone(),
    );

    let (context, filtered, filter_type, stderr_hint) = if raw_mode {
        (context, input.clone(), "passthrough:raw".to_string(), None)
    } else {
        let raw_stripped = utils::strip_ansi(&input);
        let (mut filtered, filter_type) =
            filter::registry::filter_output(&context, &input, &recipe_book);
        let (context, stdout_hint, stderr_hint) = persist_recovery_if_needed(
            context,
            &input,
            &raw_stripped,
            &filtered,
            &filter_type,
            "filter",
            None,
            config.tee.max_file_size,
            verbose,
        );
        if let Some(hint) = stdout_hint {
            if !filtered.is_empty() && !filtered.ends_with('\n') {
                filtered.push('\n');
            }
            filtered.push_str(&hint);
        }
        (context, filtered, filter_type, stderr_hint)
    };

    // Output filtered text to stdout
    print!("{}", filtered);
    if !filtered.is_empty() && !filtered.ends_with('\n') {
        println!();
    }
    if let Some(hint) = stderr_hint {
        eprintln!("{}", hint);
    }

    // Stats
    let input_tokens = utils::estimate_tokens(&input);
    let output_tokens = utils::estimate_tokens(&filtered);
    let saved = input_tokens.saturating_sub(output_tokens);
    let pct = if input_tokens > 0 {
        (saved as f64 / input_tokens as f64) * 100.0
    } else {
        0.0
    };

    if verbose {
        eprintln!(
            "tpf filter: {} tokens in, {} tokens out, {} saved ({:.1}%)",
            input_tokens, output_tokens, saved, pct
        );
    }

    // Track (always, same as normal path - even 0% savings for analytics)
    if config.tracking.enabled {
        let db_path = config.resolve_db_path();
        let raw_flag = if raw_mode { " --raw" } else { "" };
        let tpf_cmd = format!(
            "tpf filter{} --source-cmd {} --route {} --kind {} --exit-code {}",
            raw_flag,
            utils::shell_quote(&context.source_cmd),
            utils::shell_quote(&context.route),
            utils::shell_quote(&context.content_kind),
            context.exit_code,
        );

        if let Ok(tracker) = tracking::Tracker::new(&db_path) {
            let tracker = tracker.with_history_days(config.tracking.history_days);
            let entry = tracking::RecordInput {
                original_cmd: &context.source_cmd,
                tpf_cmd: &tpf_cmd,
                input_tokens,
                output_tokens,
                saved_tokens: saved,
                savings_pct: pct,
                exec_time_ms: 0,
                filter_type: &filter_type,
            };
            let _ = tracker.record_with_context(&entry, &context);
        }
    }

    Ok(())
}

fn run_summary(
    tool: Option<String>,
    project: Option<String>,
    watch: bool,
    interval: u64,
) -> Result<()> {
    let project = project.map(|p| {
        if p == "." {
            utils::resolve_project_root()
        } else {
            p
        }
    });

    let filter = tracking::QueryFilter::new()
        .with_tool(tool)
        .with_project(project);

    if watch {
        let secs = if interval == 0 { 10 } else { interval };
        loop {
            print!("\x1B[2J\x1B[H");
            print_summary(&filter)?;
            eprintln!(
                "\n  refreshing every {}s - Ctrl+C to stop  ({})",
                secs,
                chrono::Local::now().format("%H:%M:%S")
            );
            std::thread::sleep(std::time::Duration::from_secs(secs));
        }
    } else {
        print_summary(&filter)
    }
}

fn print_summary(filter: &tracking::QueryFilter) -> Result<()> {
    use colored::Colorize;
    use tracking::gain::{colorize_pct, format_number};

    let config = config::Config::load().unwrap_or_default();
    let db_path = config.resolve_db_path();
    let tracker = tracking::Tracker::new(&db_path)?;

    let summary = tracker.get_summary(filter)?;
    let hour_ago = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    let h = tracker.get_summary_since(&hour_ago, filter)?;
    let day_ago = (chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
    let d = tracker.get_summary_since(&day_ago, filter)?;

    println!("{}", "tpf savings".bold());
    println!();
    println!(
        "  {:10}  {:>8}  {:>8}  {:>8}  {:>8}",
        "period", "cmds", "input", "saved", "savings"
    );
    println!(
        "  {:10}  {:>8}  {:>8}  {:>8}  {:>8}",
        "----------", "--------", "--------", "--------", "--------"
    );
    println!(
        "  {:10}  {:>8}  {:>8}  {:>8}  {:>8}",
        "all time",
        summary.total_commands,
        format_number(summary.total_input_tokens),
        format_number(summary.total_saved_tokens),
        colorize_pct(summary.overall_savings_pct)
    );
    println!(
        "  {:10}  {:>8}  {:>8}  {:>8}  {:>8}",
        "last 24h",
        d.count,
        format_number(d.input_tokens),
        format_number(d.saved_tokens),
        colorize_pct(d.savings_pct)
    );
    println!(
        "  {:10}  {:>8}  {:>8}  {:>8}  {:>8}",
        "last hour",
        h.count,
        format_number(h.input_tokens),
        format_number(h.saved_tokens),
        colorize_pct(h.savings_pct)
    );

    Ok(())
}

fn run_top(limit: usize, tool: Option<String>, project: Option<String>) -> Result<()> {
    use colored::Colorize;
    use tracking::gain::{colorize_pct, format_number};

    let config = config::Config::load().unwrap_or_default();
    let db_path = config.resolve_db_path();
    let tracker = tracking::Tracker::new(&db_path)?;

    let project = project.map(|p| {
        if p == "." {
            utils::resolve_project_root()
        } else {
            p
        }
    });

    let filter = tracking::QueryFilter::new()
        .with_tool(tool)
        .with_project(project);

    let top = tracker.get_by_command(limit, &filter)?;

    println!("{}", "tpf top \u{2014} commands by token spend".bold());
    println!();
    println!(
        "  {:4}  {:20}  {:>8}  {:>10}  {:>10}  {:>8}",
        "#", "command", "runs", "input", "saved", "savings"
    );
    println!(
        "  {:4}  {:20}  {:>8}  {:>10}  {:>10}  {:>8}",
        "----", "--------------------", "--------", "----------", "----------", "--------"
    );

    for (i, cmd) in top.iter().enumerate() {
        let name = if cmd.command.len() > 20 {
            format!("{}...", &cmd.command[..17])
        } else {
            cmd.command.clone()
        };
        println!(
            "  {:4}  {:20}  {:>8}  {:>10}  {:>10}  {:>8}",
            i + 1,
            name,
            cmd.count,
            format_number(cmd.total_input_tokens),
            format_number(cmd.saved_tokens),
            colorize_pct(cmd.avg_savings_pct)
        );
    }

    if top.is_empty() {
        println!("  (no data yet \u{2014} run some commands through tpf first)");
    }

    Ok(())
}

struct ExecutionResult {
    tpf_cmd: String,
    raw: String,
    slug: String,
    context: filter::context::FilterContext,
}

fn output_requests_tty_retry(raw: &str) -> bool {
    let normalized = raw.to_ascii_lowercase();
    normalized.contains("requires_tty: true")
        || normalized.contains("rerun_direct_with_tty: true")
        || normalized.contains("unsupported_no_tty")
        || normalized.contains("interactive approval required but stdin is not a tty")
}

fn has_interactive_tty() -> bool {
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
}

fn should_auto_retry_with_passthrough_tty(
    exit_code: i32,
    raw: &str,
    already_passthrough_tty: bool,
    retry_supported: bool,
    interactive_tty_available: bool,
) -> bool {
    exit_code != 0
        && !already_passthrough_tty
        && retry_supported
        && interactive_tty_available
        && output_requests_tty_retry(raw)
}

fn execute_passthrough_tty(
    cmd_name: &str,
    args: &[String],
    source_cmd: &str,
    route: &'static str,
    is_exec: bool,
) -> Result<()> {
    let config = config::Config::load().unwrap_or_default();
    let timer = tracking::TimedExecution::start();
    let executable = if is_exec {
        cmd_name
    } else {
        config.resolve_command(cmd_name)
    };
    let status = std::process::Command::new(executable)
        .args(args)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .with_context(|| format!("Failed to execute in passthrough TTY mode: {}", source_cmd))?;

    let exit_code = status.code().unwrap_or(1);
    let context = filter::context::FilterContext::from_parts(
        source_cmd,
        Some(route),
        None,
        exit_code,
        false,
        is_exec,
        None,
    );

    if config.tracking.enabled {
        let db_path = config.resolve_db_path();
        let tpf_cmd = if is_exec {
            format!(
                "tpf --passthrough-tty exec {}",
                utils::shell_quote(source_cmd)
            )
        } else {
            format!("tpf --passthrough-tty {}", source_cmd)
        };
        timer.track(
            &db_path,
            &tpf_cmd,
            "",
            "",
            "passthrough:tty",
            config.tracking.history_days,
            &context,
        );
    }

    if exit_code != 0 {
        std::process::exit(exit_code);
    }

    Ok(())
}

/// Pipe input through a shell command, returning (output, exit_code).
fn pipe_through(input: &str, pipe_cmd: &str) -> Result<(String, i32)> {
    let (stdout, stderr, code) =
        utils::execute_command_with_stdin("sh", &["-c", pipe_cmd], Some(input.as_bytes()))
            .with_context(|| format!("Failed to execute pipe: {}", pipe_cmd))?;
    let combined = merge_streams(stdout, stderr);
    Ok((combined, code))
}

fn merge_streams(stdout: String, stderr: String) -> String {
    if !stderr.is_empty() && !stdout.is_empty() {
        format!("{}\n{}", stderr, stdout)
    } else if !stderr.is_empty() {
        stderr
    } else {
        stdout
    }
}

fn cap_output_size(mut raw: String) -> String {
    const MAX_OUTPUT_SIZE: usize = 5 * 1024 * 1024;
    if raw.len() > MAX_OUTPUT_SIZE {
        let mut end = MAX_OUTPUT_SIZE;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        raw.truncate(end);
        raw.push_str("\n... (output truncated at 5MB by tpf)");
    }
    raw
}

fn combine_output(stdout: String, stderr: String) -> String {
    cap_output_size(merge_streams(stdout, stderr))
}

fn process_output(
    result: ExecutionResult,
    timer: tracking::TimedExecution,
    config: &config::Config,
    recipe_book: &filter::recipes::RecipeBook,
    verbose: bool,
    raw_mode: bool,
) -> Result<()> {
    let context = result.context;

    let tee_hint = if !raw_mode && context.exit_code != 0 {
        capture::tee::tee_and_hint(
            &result.raw,
            &result.slug,
            &context.source_cmd,
            context.exit_code,
            &config.tee,
        )
    } else {
        None
    };

    let (context, filtered, filter_type, stderr_recovery_hint) = if raw_mode {
        (
            context,
            result.raw.clone(),
            "passthrough:raw".to_string(),
            None,
        )
    } else {
        // When piped, keep explicit pipe intent intact. We still allow a conservative
        // cleanup pass that strips ANSI and compacts verbose paths, but we avoid recipes
        // and truncation-oriented fallbacks.
        let (mut filtered, filter_type) = if context.piped {
            filter::generic::filter_piped_output(&context, &result.raw)
        } else {
            filter::registry::filter_output(&context, &result.raw, recipe_book)
        };

        let raw_stripped = utils::strip_ansi(&result.raw);
        let existing_handle = tee_hint.as_ref().and_then(|c| c.artifact_handle.as_deref());
        let (context, stdout_hint, stderr_hint) = persist_recovery_if_needed(
            context,
            &result.raw,
            &raw_stripped,
            &filtered,
            &filter_type,
            "command",
            existing_handle,
            config.tee.max_file_size,
            verbose,
        );
        if let Some(hint) = stdout_hint {
            if !filtered.is_empty() && !filtered.ends_with('\n') {
                filtered.push('\n');
            }
            filtered.push_str(&hint);
        }
        (context, filtered, filter_type, stderr_hint)
    };

    if !filtered.is_empty() {
        print!("{}", filtered);
        if !filtered.ends_with('\n') {
            println!();
        }
    }
    if let Some(ref capture) = tee_hint {
        eprintln!("{}", capture.hint);
    }
    if let Some(ref hint) = stderr_recovery_hint {
        eprintln!("{}", hint);
    }

    if verbose {
        let input_tokens = utils::estimate_tokens(&result.raw);
        let output_tokens = utils::estimate_tokens(&filtered);
        let saved = input_tokens.saturating_sub(output_tokens);
        let pct = if input_tokens > 0 {
            (saved as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };
        eprintln!(
            "tpf: {} tokens in, {} tokens out, {} saved ({:.1}%)",
            input_tokens, output_tokens, saved, pct
        );
    }

    if capture::learn::is_active_with_config(config) {
        capture::learn::capture_with_verbosity(
            &context.source_cmd,
            &result.raw,
            &filtered,
            &filter_type,
            context.exit_code,
            verbose,
        );
    }

    if !config.tracking.enabled {
        if context.exit_code != 0 {
            std::process::exit(context.exit_code);
        }
        return Ok(());
    }
    let db_path = config.resolve_db_path();
    timer.track(
        &db_path,
        &result.tpf_cmd,
        &result.raw,
        &filtered,
        &filter_type,
        config.tracking.history_days,
        &context,
    );

    if context.exit_code != 0 {
        std::process::exit(context.exit_code);
    }

    Ok(())
}

fn execute_filtered(
    args: Vec<OsString>,
    verbose: bool,
    passthrough_tty: bool,
    raw_mode: bool,
) -> Result<()> {
    let str_args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if str_args.is_empty() {
        anyhow::bail!("No command provided");
    }

    let full_cmd = str_args.join(" ");
    let pipe_cmd = std::env::var("TPF_PIPE").ok().filter(|s| !s.is_empty());
    // Clear so it doesn't leak to the child command
    std::env::remove_var("TPF_PIPE");

    if passthrough_tty {
        if pipe_cmd.is_some() {
            anyhow::bail!("--passthrough-tty cannot be combined with TPF_PIPE");
        }
        if verbose {
            eprintln!("tpf: passthrough_tty=on command={:?}", full_cmd);
        }
        return execute_passthrough_tty(&str_args[0], &str_args[1..], &full_cmd, "command", false);
    }

    let config = config::Config::load().unwrap_or_default();
    let recipe_book = filter::recipes::RecipeBook::load();

    if verbose {
        let unknown_profiles = config.execution_shaping.unknown_profiles();
        if config.execution_shaping.enabled && !unknown_profiles.is_empty() {
            eprintln!(
                "tpf: execution_shaping: unknown profile(s) ignored: {}",
                unknown_profiles.join(", ")
            );
        }
        let classification = filter::registry::classify_command(&full_cmd);
        eprintln!(
            "tpf: command={:?} classification={:?}",
            full_cmd, classification
        );
        if let Some(ref p) = pipe_cmd {
            eprintln!("tpf: pipe={:?}", p);
        }
        if !recipe_book.is_empty() {
            eprintln!("tpf: {} recipes loaded", recipe_book.list().len());
        }
        for w in &recipe_book.warnings {
            eprintln!("tpf: recipe warning: {}", w);
        }
    }

    let original_cmd_name = str_args[0].clone();
    let original_cmd_args = str_args[1..].to_vec();
    let command_shape = if pipe_cmd.is_some() || raw_mode {
        execution_shaping::CommandShape::passthrough(&original_cmd_name, &original_cmd_args)
    } else {
        execution_shaping::shape_external_command(
            &original_cmd_name,
            &original_cmd_args,
            &config.execution_shaping,
        )
    };
    let cmd_args: Vec<&str> = command_shape.args.iter().map(|s| s.as_str()).collect();

    if verbose {
        if let Some(ref profile) = command_shape.injected_profile {
            eprintln!(
                "tpf: execution profile={:?} effective_cmd={:?}",
                profile, command_shape.effective_cmd
            );
        }
    }

    let timer = tracking::TimedExecution::start();

    // Run the command with exact argv
    let executable = config.resolve_command(&command_shape.cmd_name);
    let (stdout, stderr, exit_code) = utils::execute_command(executable, &cmd_args)
        .with_context(|| format!("Failed to execute: {}", full_cmd))?;

    // If TPF_PIPE is set, pipe output through the pipe command before applying the 5MB cap.
    // When stdout (after ANSI stripping) is a valid JSON/NDJSON payload, feed clean JSON
    // stdout to the pipe without child stderr so neither ANSI escapes nor incidental stderr
    // warnings corrupt structured JSON pipelines (e.g. `jq`).
    let (final_output, pipe_exit_code) = if let Some(ref pipe) = pipe_cmd {
        let stdout_clean = utils::strip_ansi(&stdout);
        let stdout_is_json =
            !stdout_clean.is_empty() && filter::generic::is_json_payload(&stdout_clean);
        if stdout_is_json {
            let (piped_out, code) = pipe_through(&stdout_clean, pipe)?;
            let merged = if !stderr.is_empty() && (exit_code != 0 || code != 0) {
                merge_streams(piped_out, stderr)
            } else {
                piped_out
            };
            (cap_output_size(merged), code)
        } else {
            let merged = merge_streams(stdout, stderr);
            let (piped_out, code) = pipe_through(&merged, pipe)?;
            (cap_output_size(piped_out), code)
        }
    } else {
        let code = exit_code;
        (combine_output(stdout, stderr), code)
    };

    // Use pipe exit code if piped, otherwise original
    let final_exit_code = if pipe_cmd.is_some() {
        pipe_exit_code
    } else {
        exit_code
    };

    if should_auto_retry_with_passthrough_tty(
        final_exit_code,
        &final_output,
        passthrough_tty,
        pipe_cmd.is_none(),
        has_interactive_tty(),
    ) {
        eprintln!("tpf: detected TTY-required approval flow; rerunning with inherited stdio");
        return execute_passthrough_tty(
            &original_cmd_name,
            &original_cmd_args,
            &full_cmd,
            "command",
            false,
        );
    }

    let slug: String = original_cmd_name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();

    // For tracking: full_cmd includes the pipe for accurate pipeline_pattern
    let tracking_cmd = if let Some(ref pipe) = pipe_cmd {
        format!("{} | {}", full_cmd, pipe)
    } else {
        full_cmd.clone()
    };
    let mut context = filter::context::FilterContext::from_parts(
        &tracking_cmd,
        Some("command"),
        command_shape.content_kind.as_deref(),
        final_exit_code,
        pipe_cmd.is_some(),
        false,
        None,
    );
    if let Some(profile) = command_shape.injected_profile.clone() {
        context = context.with_effective_command(command_shape.effective_cmd.clone(), profile);
    }

    let raw_prefix = if raw_mode { "--raw " } else { "" };
    let result = ExecutionResult {
        tpf_cmd: if let Some(ref pipe) = pipe_cmd {
            format!(
                "TPF_PIPE={} tpf {}{}",
                utils::shell_quote(pipe),
                raw_prefix,
                full_cmd
            )
        } else {
            format!("tpf {}{}", raw_prefix, full_cmd)
        },
        raw: final_output,
        slug,
        context,
    };

    process_output(result, timer, &config, &recipe_book, verbose, raw_mode)
}

fn execute_shell_pipeline(
    args: Vec<String>,
    verbose: bool,
    passthrough_tty: bool,
    raw_mode: bool,
) -> Result<()> {
    let full_cmd = args.join(" ");
    if full_cmd.is_empty() {
        anyhow::bail!("No command provided");
    }

    if passthrough_tty {
        if verbose {
            eprintln!("tpf: passthrough_tty=on exec={:?}", full_cmd);
        }
        return execute_passthrough_tty(
            "sh",
            &["-c".to_string(), full_cmd.clone()],
            &full_cmd,
            "exec",
            true,
        );
    }

    let config = config::Config::load().unwrap_or_default();
    let recipe_book = filter::recipes::RecipeBook::load();
    let has_pipe = utils::extract_first_pipe_segment(&full_cmd) != full_cmd;
    let context = filter::context::FilterContext::from_parts(
        &full_cmd,
        Some("exec"),
        None,
        0,
        has_pipe,
        true,
        None,
    );

    if verbose {
        let classification = filter::registry::classify_command(&context.normalized_cmd);
        eprintln!(
            "tpf exec: cmd={:?} normalized={:?} classification={:?}",
            full_cmd, context.normalized_cmd, classification
        );
        if !recipe_book.is_empty() {
            eprintln!("tpf: {} recipes loaded", recipe_book.list().len());
        }
    }

    let timer = tracking::TimedExecution::start();
    let (stdout, stderr, exit_code) = utils::execute_command("sh", &["-c", &full_cmd])
        .with_context(|| format!("Failed to execute pipeline: {}", full_cmd))?;
    let raw = combine_output(stdout, stderr);

    if should_auto_retry_with_passthrough_tty(
        exit_code,
        &raw,
        passthrough_tty,
        true,
        has_interactive_tty(),
    ) {
        eprintln!("tpf: detected TTY-required approval flow; rerunning with inherited stdio");
        return execute_passthrough_tty(
            "sh",
            &["-c".to_string(), full_cmd.clone()],
            &full_cmd,
            "exec",
            true,
        );
    }

    let context = filter::context::FilterContext::from_parts(
        &full_cmd,
        Some("exec"),
        None,
        exit_code,
        has_pipe,
        true,
        None,
    );

    let slug: String = context
        .normalized_cmd
        .split_whitespace()
        .next()
        .unwrap_or("cmd")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();

    let raw_prefix = if raw_mode { "--raw " } else { "" };
    let result = ExecutionResult {
        tpf_cmd: format!("tpf {}exec {}", raw_prefix, utils::shell_quote(&full_cmd)),
        raw,
        slug,
        context,
    };

    process_output(result, timer, &config, &recipe_book, verbose, raw_mode)
}

#[cfg(test)]
mod tests {
    use super::{
        output_requests_tty_retry, should_auto_retry_with_passthrough_tty,
        should_persist_recovery_artifact, Cli, Commands,
    };
    use clap::Parser;

    #[test]
    fn test_output_requests_tty_retry_machine_readable_hints() {
        let raw = "requires_tty: true\nrerun_direct_with_tty: true\nsuggested_command: node src/cli.js workflow run";
        assert!(output_requests_tty_retry(raw));
    }

    #[test]
    fn test_output_requests_tty_retry_human_fallback_phrase() {
        assert!(output_requests_tty_retry(
            "Interactive approval required but stdin is not a TTY."
        ));
        assert!(output_requests_tty_retry("unsupported_no_tty"));
    }

    #[test]
    fn test_output_requests_tty_retry_ignores_unrelated_output() {
        assert!(!output_requests_tty_retry("permission denied"));
    }

    #[test]
    fn test_should_auto_retry_with_passthrough_tty_requires_eligible_conditions() {
        assert!(should_auto_retry_with_passthrough_tty(
            17,
            "requires_tty: true",
            false,
            true,
            true,
        ));
        assert!(!should_auto_retry_with_passthrough_tty(
            0,
            "requires_tty: true",
            false,
            true,
            true,
        ));
        assert!(!should_auto_retry_with_passthrough_tty(
            17,
            "requires_tty: true",
            true,
            true,
            true,
        ));
        assert!(!should_auto_retry_with_passthrough_tty(
            17,
            "requires_tty: true",
            false,
            false,
            true,
        ));
        assert!(!should_auto_retry_with_passthrough_tty(
            17,
            "requires_tty: true",
            false,
            true,
            false,
        ));
    }

    #[test]
    fn test_should_persist_recovery_artifact_matrix() {
        assert!(!should_persist_recovery_artifact("", "", "generic:summary"));
        assert!(!should_persist_recovery_artifact(
            "same",
            "same",
            "generic:summary"
        ));
        assert!(!should_persist_recovery_artifact(
            "same\n",
            "same",
            "recipe:git-status-clean"
        ));
        assert!(!should_persist_recovery_artifact(
            "raw",
            "clean",
            "passthrough"
        ));
        assert!(!should_persist_recovery_artifact(
            "raw",
            "clean",
            "passthrough:json"
        ));
        assert!(!should_persist_recovery_artifact(
            "raw",
            "clean",
            "passthrough:raw"
        ));
        assert!(!should_persist_recovery_artifact(
            "raw",
            "clean",
            "recipe:foo:passthrough"
        ));
        assert!(!should_persist_recovery_artifact(
            "raw",
            "clean",
            "generic:light"
        ));
        assert!(!should_persist_recovery_artifact(
            "raw",
            "clean",
            "piped:json"
        ));
        assert!(should_persist_recovery_artifact(
            "raw",
            "sum",
            "generic:summary"
        ));
        assert!(should_persist_recovery_artifact(
            "raw",
            "err",
            "generic:error"
        ));
        assert!(should_persist_recovery_artifact(
            "raw",
            "tst",
            "generic:test"
        ));
        assert!(should_persist_recovery_artifact(
            "raw",
            "... (120 total lines, showing first 100)",
            "stub"
        ));
        assert!(!should_persist_recovery_artifact(
            "raw",
            "file_a\nfile_b",
            "stub"
        ));
        assert!(should_persist_recovery_artifact(
            "raw",
            "cut",
            "recipe:custom"
        ));
    }

    #[test]
    fn test_cli_raw_flag_does_not_steal_child_or_rewrite_raw_args() {
        let top_raw = Cli::try_parse_from(["tpf", "--raw", "python3", "script.py"])
            .expect("parse tpf --raw python3");
        assert!(top_raw.raw);
        match top_raw.command {
            Some(Commands::External(args)) => {
                assert_eq!(args, vec!["python3", "script.py"]);
            }
            _ => panic!("expected External"),
        }

        let child_raw =
            Cli::try_parse_from(["tpf", "git", "diff", "--raw"]).expect("parse tpf git diff --raw");
        assert!(!child_raw.raw);
        match child_raw.command {
            Some(Commands::External(args)) => {
                assert_eq!(args, vec!["git", "diff", "--raw"]);
            }
            _ => panic!("expected External"),
        }

        let rewrite_raw = Cli::try_parse_from(["tpf", "rewrite", "git", "diff", "--raw"])
            .expect("parse tpf rewrite git diff --raw");
        assert!(!rewrite_raw.raw);
        match rewrite_raw.command {
            Some(Commands::Rewrite { args }) => {
                assert_eq!(args, vec!["git", "diff", "--raw"]);
            }
            _ => panic!("expected Rewrite"),
        }
    }
}
