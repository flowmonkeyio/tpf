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
    /// Filter arbitrary text from stdin (for LLM prompt compression)
    Filter {
        #[arg(long, help = "Tag for LLM tool tracking (e.g. phalanx, claude)")]
        tool: Option<String>,
        #[arg(long, help = "Label for stats output")]
        label: Option<String>,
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
        Some(Commands::Init { tool }) => cli::setup::init(tool),
        Some(Commands::Uninstall { tool }) => cli::setup::uninstall(tool),
        Some(Commands::Filter { tool, label }) => filter_stdin(tool, label, cli.verbose),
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

    // When piped, the agent already shaped the output — skip recipe filtering,
    // but still strip ANSI codes (invisible bytes that waste tokens)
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

fn filter_stdin(tool: Option<String>, label: Option<String>, verbose: bool) -> Result<()> {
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

    // Apply filtering: ANSI strip + recipe matching + generic text compression
    let stripped = utils::strip_ansi(&input);

    // Try recipe-based filtering (recipes can match on label or tool)
    let recipe_cmd = label.as_deref().unwrap_or("filter");
    let project_path = utils::resolve_project_root();
    let (after_recipes, filter_type) = if let Some(recipe) = recipe_book.find(recipe_cmd, &project_path) {
        (recipe.apply(&stripped), format!("recipe:{}", recipe.name))
    } else {
        (stripped, "text".to_string())
    };

    // Generic text compression: collapse blank lines, deduplicate consecutive lines, trim
    let filtered = compress_text(&after_recipes);

    // Write filtered text to stdout
    print!("{}", filtered);

    // Stats to stderr
    let input_tokens = utils::estimate_tokens(&input);
    let output_tokens = utils::estimate_tokens(&filtered);
    let saved = input_tokens.saturating_sub(output_tokens);
    let pct = if input_tokens > 0 {
        (saved as f64 / input_tokens as f64) * 100.0
    } else {
        0.0
    };

    let label_str = label.as_deref().unwrap_or("");
    if verbose || saved > 0 {
        eprintln!(
            "tpf filter{}: {} tokens in, {} tokens out, {} saved ({:.1}%)",
            if label_str.is_empty() { String::new() } else { format!(" [{}]", label_str) },
            input_tokens, output_tokens, saved, pct
        );
    }

    // Track savings if tracking is enabled
    if config.tracking.enabled && saved > 0 {
        let db_path = config.resolve_db_path();
        let timer = tracking::TimedExecution::start();
        let tool_tag = tool.unwrap_or_else(|| std::env::var("TPF_LLM_TOOL").unwrap_or_default());
        if !tool_tag.is_empty() {
            std::env::set_var("TPF_LLM_TOOL", &tool_tag);
        }
        timer.track(
            &db_path,
            &format!("tpf filter {}", label_str),
            &format!("tpf filter {}", label_str),
            &input,
            &filtered,
            &filter_type,
            config.tracking.history_days,
        );
    }

    Ok(())
}

/// Generic text compression for arbitrary text (prompts, documents, etc.).
/// - Collapse 3+ consecutive blank lines to 2
/// - Collapse runs of spaces/tabs to single space
/// - Strip trailing whitespace per line
/// - Deduplicate consecutive identical non-empty lines
/// - Trim leading/trailing whitespace
fn compress_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }

    let lines: Vec<&str> = text.lines().collect();
    let mut result: Vec<String> = Vec::with_capacity(lines.len());
    let mut consecutive_blanks = 0;

    for line in &lines {
        let trimmed_end = line.trim_end();
        // Collapse horizontal whitespace runs
        let compressed: String = collapse_horizontal_whitespace(trimmed_end);

        if compressed.trim().is_empty() {
            consecutive_blanks += 1;
            if consecutive_blanks <= 2 {
                result.push(String::new());
            }
        } else {
            consecutive_blanks = 0;
            // Deduplicate consecutive identical lines
            if result.last().map_or(true, |prev| prev != &compressed) {
                result.push(compressed);
            }
        }
    }

    let out = result.join("\n");
    out.trim().to_string()
}

fn collapse_horizontal_whitespace(line: &str) -> String {
    let mut result = String::with_capacity(line.len());
    let mut in_whitespace = false;
    for c in line.chars() {
        if c == ' ' || c == '\t' {
            if !in_whitespace {
                result.push(' ');
                in_whitespace = true;
            }
        } else {
            result.push(c);
            in_whitespace = false;
        }
    }
    result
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
