mod config;
mod gain;
mod learn;
mod registry;
mod rewrite;
mod tee;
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
    command: Commands,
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
        #[arg(long, help = "Current project only")]
        project: bool,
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
    /// Review captured learn data (enable capture with TPF_LEARN=1)
    Learn,
    /// Install TPF adapters for LLM tools [Phase 2]
    Init,
    /// Remove TPF adapters [Phase 2]
    Uninstall,
    /// Run any command with TPF filtering and tracking
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

fn main() {
    let cli = Cli::parse();

    let result = match cli.command {
        Commands::Rewrite { args } => {
            let cmd = args.join(" ");
            rewrite::run(&cmd)
        }
        Commands::Gain {
            project,
            history,
            daily,
            weekly,
            monthly,
            all,
            tool,
            format,
        } => {
            let config = config::Config::load().unwrap_or_default();
            let db_path = config.resolve_db_path();
            gain::run(
                &db_path,
                project,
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
        Commands::Learn => learn::show(),
        Commands::Init => {
            println!("Coming in Phase 2. See DESIGN.md for planned features.");
            Ok(())
        }
        Commands::Uninstall => {
            println!("Coming in Phase 2. See DESIGN.md for planned features.");
            Ok(())
        }
        Commands::External(args) => execute_filtered(args, cli.verbose),
    };

    if let Err(e) = result {
        eprintln!("tpf: error: {:#}", e);
        std::process::exit(1);
    }
}

fn execute_filtered(args: Vec<OsString>, verbose: bool) -> Result<()> {
    // 1. Convert OsString to String
    let str_args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if str_args.is_empty() {
        anyhow::bail!("No command provided");
    }

    // 2. Split command and args
    let cmd_name = &str_args[0];
    let cmd_args: Vec<&str> = str_args[1..].iter().map(|s| s.as_str()).collect();
    let full_cmd = str_args.join(" ");

    // 3. Load config
    let config = config::Config::load().unwrap_or_default();
    let db_path = config.resolve_db_path();

    // 4. Classify
    let classification = registry::classify_command(&full_cmd);

    if verbose {
        eprintln!(
            "tpf: command={:?} classification={:?}",
            full_cmd, classification
        );
    }

    // 5. Start timer
    let timer = tracking::TimedExecution::start();

    // 6. Execute real command
    let (stdout, stderr, exit_code) = utils::execute_command(cmd_name, &cmd_args)
        .with_context(|| format!("Failed to execute: {}", full_cmd))?;

    // 7. Combine output (stderr first), cap at 5MB to prevent OOM
    const MAX_OUTPUT_SIZE: usize = 5 * 1024 * 1024;
    let mut raw = if !stderr.is_empty() && !stdout.is_empty() {
        format!("{}\n{}", stderr, stdout)
    } else if !stderr.is_empty() {
        stderr
    } else {
        stdout
    };
    if raw.len() > MAX_OUTPUT_SIZE {
        // Find a safe UTF-8 boundary
        let mut end = MAX_OUTPUT_SIZE;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        raw.truncate(end);
        raw.push_str("\n... (output truncated at 5MB by tpf)");
    }

    // 8. Apply filter or passthrough
    let (filtered, filter_type) = match classification {
        registry::Classification::Supported { ref category } => {
            let f = registry::apply_filter(category, &full_cmd, &raw);
            (f, "stub")
        }
        _ => (raw.clone(), "passthrough"),
    };

    // 9. Tee on failure
    let slug: String = cmd_name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    let hint = if exit_code != 0 {
        tee::tee_and_hint(&raw, &slug, exit_code, &config.tee)
    } else {
        None
    };

    // 10. Print output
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
        let input_tokens = utils::estimate_tokens(&raw);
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

    // 11. Learn capture (if TPF_LEARN=1)
    if learn::is_active() {
        learn::capture(&full_cmd, &raw, &filtered, filter_type, exit_code);
    }

    // 12. Track (if enabled in config)
    if !config.tracking.enabled {
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
        return Ok(());
    }
    let tpf_cmd = format!("tpf {}", full_cmd);
    timer.track(
        &db_path,
        &full_cmd,
        &tpf_cmd,
        &raw,
        &filtered,
        filter_type,
        config.tracking.history_days,
    );

    // 12. Propagate exit code
    if exit_code != 0 {
        std::process::exit(exit_code);
    }

    Ok(())
}
