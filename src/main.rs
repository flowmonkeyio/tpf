//! tpf — Token Proxy Filter
//!
//! Tool-agnostic CLI proxy that minimizes LLM token consumption by filtering
//! command output. Works with Claude Code, Gemini CLI, and Codex.
//!
//! Two execution paths:
//! - **External** (`tpf <cmd>`) — direct argv, optional piping via `TPF_PIPE`
//! - **Exec** (`tpf exec '<pipeline>'`) — full shell interpretation via `sh -c`
//!
//! Both paths go through `process_output()` for filtering, tracking, and learn capture.

mod capture;
mod cli;
mod config;
mod filter;
mod guide;
mod starter_recipes;
mod tracking;
mod utils;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::ffi::OsString;

#[derive(Parser)]
#[command(
    name = "tpf",
    version,
    about = "Token Proxy Filter — minimize LLM token consumption",
    after_help = "Run any command through TPF:\n  tpf git status\n  tpf cargo test\n  tpf ls -la\n\nSupported: git, cargo, ls, eza, exa, find, tree (more in Phase 2)"
)]
struct Cli {
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Rewrite a command for LLM hook adapters (used by hooks, not users)
    Rewrite {
        #[arg(trailing_var_arg = true)]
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
            help = "Show all breakdowns (category, filter type, exec time, cumulative, project×tool)"
        )]
        all: bool,
        #[arg(long, help = "Filter by LLM tool (claude/gemini/codex)")]
        tool: Option<String>,
        #[arg(long, help = "Output format (json)")]
        format: Option<String>,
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
        #[arg(long, help = "Validate all recipe regex patterns")]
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
        #[arg(long, help = "Command name for recipe matching (e.g. 'jest', 'psql')")]
        cmd: Option<String>,
        #[arg(long, help = "LLM tool for tracking (e.g. phalanx, claude)")]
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
    /// Top commands by token spend
    Top {
        #[arg(long, default_value = "10", help = "Number of entries to show")]
        limit: usize,
        #[arg(long, help = "Filter by LLM tool")]
        tool: Option<String>,
        #[arg(long, help = "Filter by project", num_args = 0..=1, default_missing_value = ".")]
        project: Option<String>,
    },
    /// Run a shell pipeline with TPF filtering and tracking
    Exec {
        #[arg(trailing_var_arg = true, required = true)]
        args: Vec<String>,
    },
    /// Run any command with TPF filtering and tracking
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

fn main() {
    let cli = Cli::parse();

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
        }) => {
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
            Ok(())
        }
        Some(Commands::RecipeInstall { project, filename }) => {
            filter::recipes::install_from_stdin(project, filename)
        }
        Some(Commands::Filter { cmd, tool }) => filter_stdin(cmd, tool, cli.verbose),
        Some(Commands::Summary {
            tool,
            project,
            watch,
            interval,
        }) => run_summary(tool, project, watch, interval),
        Some(Commands::Top {
            limit,
            tool,
            project,
        }) => run_top(limit, tool, project),
        Some(Commands::Init { tool }) => cli::setup::init(tool),
        Some(Commands::Uninstall { tool }) => cli::setup::uninstall(tool),
        Some(Commands::Exec { args }) => execute_shell_pipeline(args, cli.verbose),
        Some(Commands::External(args)) => execute_filtered(args, cli.verbose),
    };

    if let Err(e) = result {
        eprintln!("tpf: error: {:#}", e);
        std::process::exit(1);
    }
}

fn handle_learn(action: Option<String>) -> Result<()> {
    match action.as_deref() {
        Some("on") => {
            config::Config::set_learn_enabled(true)?;
            println!("Learn mode: {}", colored::Colorize::green("ON"));
            println!("Raw command output will be saved to ~/.local/share/tpf/learn/");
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
                println!("Raw command output will be saved to ~/.local/share/tpf/learn/");
            } else {
                println!("Learn mode: {}", colored::Colorize::dimmed("OFF"));
            }
            Ok(())
        }
    }
}

/// Filter arbitrary text from stdin through the recipe pipeline.
/// Same filter cascade as command output: recipe > stub > passthrough.
/// No hardcoded compression — if you want dedup/blank-collapse, use a recipe.
fn filter_stdin(cmd: Option<String>, tool: Option<String>, verbose: bool) -> Result<()> {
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
    let project_path = utils::resolve_project_root();

    // Use --cmd for recipe matching, default to "filter"
    let match_cmd = cmd.as_deref().unwrap_or("filter");

    // Same cascade as process_output: recipe > stub > passthrough
    let (filtered, filter_type) =
        filter::registry::filter_output(match_cmd, &input, &recipe_book, &project_path);

    // Output filtered text to stdout
    print!("{}", filtered);
    if !filtered.is_empty() && !filtered.ends_with('\n') {
        println!();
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

    // Track (always, same as normal path — even 0% savings for analytics)
    if config.tracking.enabled {
        let db_path = config.resolve_db_path();
        let llm_tool = tool.unwrap_or_else(|| std::env::var("TPF_LLM_TOOL").unwrap_or_default());
        let llm_model = std::env::var("TPF_LLM_MODEL").unwrap_or_default();
        let project = utils::resolve_project_root();

        if let Ok(tracker) = tracking::Tracker::new(&db_path) {
            let tracker = tracker.with_history_days(config.tracking.history_days);
            let _ = tracker.record(
                &format!("filter {}", match_cmd),
                &format!("tpf filter {}", match_cmd),
                input_tokens,
                output_tokens,
                saved,
                pct,
                0,
                &project,
                &llm_tool,
                &llm_model,
                &filter_type,
            );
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
                "\n  refreshing every {}s — Ctrl+C to stop  ({})",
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

    let config = config::Config::load().unwrap_or_default();
    let db_path = config.resolve_db_path();
    let tracker = tracking::Tracker::new(&db_path)?;

    // Overall
    let summary = tracker.get_summary(filter)?;

    // Last hour
    let hour_ago = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    let (h_count, h_input, h_saved, h_pct) = tracker.get_summary_since(&hour_ago, filter)?;

    // Last 24h
    let day_ago = (chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
    let (d_count, d_input, d_saved, d_pct) = tracker.get_summary_since(&day_ago, filter)?;

    fn fmt_tokens(n: usize) -> String {
        if n >= 1_000_000 {
            format!("{:.1}M", n as f64 / 1_000_000.0)
        } else if n >= 1_000 {
            format!("{:.1}K", n as f64 / 1_000.0)
        } else {
            format!("{}", n)
        }
    }

    fn color_pct(pct: f64) -> colored::ColoredString {
        use colored::Colorize;
        let s = format!("{:.1}%", pct);
        if pct >= 70.0 {
            s.green()
        } else if pct >= 40.0 {
            s.yellow()
        } else {
            s.red()
        }
    }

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
        fmt_tokens(summary.total_input_tokens),
        fmt_tokens(summary.total_saved_tokens),
        color_pct(summary.overall_savings_pct)
    );
    println!(
        "  {:10}  {:>8}  {:>8}  {:>8}  {:>8}",
        "last 24h",
        d_count,
        fmt_tokens(d_input),
        fmt_tokens(d_saved),
        color_pct(d_pct)
    );
    println!(
        "  {:10}  {:>8}  {:>8}  {:>8}  {:>8}",
        "last hour",
        h_count,
        fmt_tokens(h_input),
        fmt_tokens(h_saved),
        color_pct(h_pct)
    );

    Ok(())
}

fn run_top(limit: usize, tool: Option<String>, project: Option<String>) -> Result<()> {
    use colored::Colorize;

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

    let top = tracker.get_top_by_spend(limit, &filter)?;

    fn fmt_tokens(n: usize) -> String {
        if n >= 1_000_000 {
            format!("{:.1}M", n as f64 / 1_000_000.0)
        } else if n >= 1_000 {
            format!("{:.1}K", n as f64 / 1_000.0)
        } else {
            format!("{}", n)
        }
    }

    fn color_pct(pct: f64) -> colored::ColoredString {
        use colored::Colorize;
        let s = format!("{:.1}%", pct);
        if pct >= 70.0 {
            s.green()
        } else if pct >= 40.0 {
            s.yellow()
        } else {
            s.red()
        }
    }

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
            fmt_tokens(cmd.total_input_tokens),
            fmt_tokens(cmd.saved_tokens),
            color_pct(cmd.avg_savings_pct)
        );
    }

    if top.is_empty() {
        println!("  (no data yet \u{2014} run some commands through tpf first)");
    }

    Ok(())
}

struct ExecutionResult {
    full_cmd: String,
    classify_cmd: String,
    tpf_cmd: String,
    raw: String,
    exit_code: i32,
    slug: String,
    piped: bool,
}

/// Pipe input through a shell command, returning (output, exit_code).
fn pipe_through(input: &str, pipe_cmd: &str) -> Result<(String, i32)> {
    use std::io::Write;
    let mut child = std::process::Command::new("sh")
        .args(["-c", pipe_cmd])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .with_context(|| format!("Failed to spawn pipe: {}", pipe_cmd))?;

    if let Some(mut stdin) = child.stdin.take() {
        // Write in a thread to avoid deadlock if pipe command's buffer fills
        let input_bytes = input.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input_bytes);
        });
    }

    let output = child
        .wait_with_output()
        .with_context(|| format!("Failed to wait on pipe: {}", pipe_cmd))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let code = output.status.code().unwrap_or(-1);

    // Combine pipe's stderr with its stdout (stderr first, same as normal path)
    let combined = if !stderr.is_empty() && !stdout.is_empty() {
        format!("{}\n{}", stderr, stdout)
    } else if !stderr.is_empty() {
        stderr
    } else {
        stdout
    };

    Ok((combined, code))
}

fn combine_output(stdout: String, stderr: String) -> String {
    const MAX_OUTPUT_SIZE: usize = 5 * 1024 * 1024;
    let mut raw = if !stderr.is_empty() && !stdout.is_empty() {
        format!("{}\n{}", stderr, stdout)
    } else if !stderr.is_empty() {
        stderr
    } else {
        stdout
    };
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

fn process_output(
    result: ExecutionResult,
    timer: tracking::TimedExecution,
    config: &config::Config,
    recipe_book: &filter::recipes::RecipeBook,
    verbose: bool,
) -> Result<()> {
    let project_path = utils::resolve_project_root();

    // When piped, skip recipe filtering — the agent explicitly piped to control
    // output size (e.g. `| head -120`). Applying max_lines would truncate further.
    let (filtered, filter_type) = if result.piped {
        (utils::strip_ansi(&result.raw), "piped".to_string())
    } else {
        filter::registry::filter_output(
            &result.classify_cmd,
            &result.raw,
            recipe_book,
            &project_path,
        )
    };

    let hint = if result.exit_code != 0 {
        capture::tee::tee_and_hint(&result.raw, &result.slug, result.exit_code, &config.tee)
    } else {
        None
    };

    if !filtered.is_empty() {
        print!("{}", filtered);
        if !filtered.ends_with('\n') {
            println!();
        }
    }
    if let Some(ref h) = hint {
        eprintln!("{}", h);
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
        capture::learn::capture(
            &result.full_cmd,
            &result.raw,
            &filtered,
            &filter_type,
            result.exit_code,
        );
    }

    if !config.tracking.enabled {
        if result.exit_code != 0 {
            std::process::exit(result.exit_code);
        }
        return Ok(());
    }
    let db_path = config.resolve_db_path();
    timer.track(
        &db_path,
        &result.full_cmd,
        &result.tpf_cmd,
        &result.raw,
        &filtered,
        &filter_type,
        config.tracking.history_days,
    );

    if result.exit_code != 0 {
        std::process::exit(result.exit_code);
    }

    Ok(())
}

fn execute_filtered(args: Vec<OsString>, verbose: bool) -> Result<()> {
    let str_args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if str_args.is_empty() {
        anyhow::bail!("No command provided");
    }

    let cmd_name = &str_args[0];
    let cmd_args: Vec<&str> = str_args[1..].iter().map(|s| s.as_str()).collect();
    let full_cmd = str_args.join(" ");
    let pipe_cmd = std::env::var("TPF_PIPE").ok().filter(|s| !s.is_empty());
    // Clear so it doesn't leak to the child command
    std::env::remove_var("TPF_PIPE");

    let config = config::Config::load().unwrap_or_default();
    let recipe_book = filter::recipes::RecipeBook::load();

    if verbose {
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

    let timer = tracking::TimedExecution::start();

    // Run the command with exact argv
    let (stdout, stderr, exit_code) = utils::execute_command(cmd_name, &cmd_args)
        .with_context(|| format!("Failed to execute: {}", full_cmd))?;

    // If TPF_PIPE is set, pipe combined output through the pipe command
    let (final_output, pipe_exit_code) = if let Some(ref pipe) = pipe_cmd {
        let combined = combine_output(stdout, stderr);
        pipe_through(&combined, pipe)?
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

    let slug: String = cmd_name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();

    // For tracking: full_cmd includes the pipe for accurate pipeline_pattern
    let tracking_cmd = if let Some(ref pipe) = pipe_cmd {
        format!("{} | {}", full_cmd, pipe)
    } else {
        full_cmd.clone()
    };

    let result = ExecutionResult {
        tpf_cmd: if pipe_cmd.is_some() {
            format!(
                "TPF_PIPE={} tpf {}",
                utils::shell_quote(pipe_cmd.as_ref().unwrap()),
                full_cmd
            )
        } else {
            format!("tpf {}", full_cmd)
        },
        classify_cmd: full_cmd,
        full_cmd: tracking_cmd,
        raw: final_output,
        exit_code: final_exit_code,
        slug,
        piped: pipe_cmd.is_some(),
    };

    process_output(result, timer, &config, &recipe_book, verbose)
}

fn execute_shell_pipeline(args: Vec<String>, verbose: bool) -> Result<()> {
    let full_cmd = args.join(" ");
    if full_cmd.is_empty() {
        anyhow::bail!("No command provided");
    }

    let classify_cmd = utils::extract_first_pipe_segment(&full_cmd).to_string();

    let config = config::Config::load().unwrap_or_default();
    let recipe_book = filter::recipes::RecipeBook::load();

    if verbose {
        let classification = filter::registry::classify_command(&classify_cmd);
        eprintln!(
            "tpf exec: cmd={:?} classify={:?} classification={:?}",
            full_cmd, classify_cmd, classification
        );
        if !recipe_book.is_empty() {
            eprintln!("tpf: {} recipes loaded", recipe_book.list().len());
        }
    }

    let timer = tracking::TimedExecution::start();
    let (stdout, stderr, exit_code) = utils::execute_command("sh", &["-c", &full_cmd])
        .with_context(|| format!("Failed to execute pipeline: {}", full_cmd))?;

    let slug: String = classify_cmd
        .split_whitespace()
        .next()
        .unwrap_or("cmd")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();

    let has_pipe = classify_cmd != full_cmd;

    let result = ExecutionResult {
        tpf_cmd: format!("tpf exec {}", utils::shell_quote(&full_cmd)),
        classify_cmd,
        full_cmd,
        raw: combine_output(stdout, stderr),
        exit_code,
        slug,
        piped: has_pipe,
    };

    process_output(result, timer, &config, &recipe_book, verbose)
}
