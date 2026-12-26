//! Quick status dashboard — shown when `tpf` is run with no arguments.
//!
//! Displays learn mode, recipe count, tracking summary, and hook status.

use anyhow::Result;
use colored::Colorize;
use std::path::Path;

use crate::config::Config;
use crate::filter::recipes::RecipeBook;
use crate::tracking::Tracker;

fn format_compact(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        format!("{}", n)
    }
}

struct HookStatus {
    name: &'static str,
    installed: bool,
}

fn detect_hooks() -> Vec<HookStatus> {
    let home = match crate::config::tpf_home_dir() {
        Some(h) => h,
        None => {
            return vec![
                HookStatus {
                    name: "Claude",
                    installed: false,
                },
                HookStatus {
                    name: "Gemini",
                    installed: false,
                },
                HookStatus {
                    name: "Codex",
                    installed: false,
                },
            ];
        }
    };

    let claude = home.join(".claude/hooks/tpf-rewrite.sh").exists();
    let gemini = home.join(".gemini/hooks/tpf-rewrite.sh").exists();
    let codex = codex_has_tpf(&home.join(".codex/AGENTS.md"));

    vec![
        HookStatus {
            name: "Claude",
            installed: claude,
        },
        HookStatus {
            name: "Gemini",
            installed: gemini,
        },
        HookStatus {
            name: "Codex",
            installed: codex,
        },
    ]
}

fn codex_has_tpf(agents_path: &Path) -> bool {
    if !agents_path.exists() {
        return false;
    }
    std::fs::read_to_string(agents_path)
        .map(|c| c.contains("tpf"))
        .unwrap_or(false)
}

fn tracking_summary(db_path: &Path) -> (usize, usize, usize) {
    // Returns (count, saved_tokens, input_tokens)
    let tracker = match Tracker::new(db_path) {
        Ok(t) => t,
        Err(_) => return (0, 0, 0),
    };
    tracker.aggregate_totals().unwrap_or((0, 0, 0))
}

pub fn run() -> Result<()> {
    let config = Config::load().unwrap_or_default();
    let db_path = config.resolve_db_path();

    // Learn status
    let learn_env = std::env::var("TPF_LEARN").unwrap_or_default() == "1";
    let learn_on = config.learn.enabled || learn_env;
    let learn_display = if learn_on {
        "ON".green().bold().to_string()
    } else {
        "OFF".dimmed().to_string()
    };

    // Recipes
    let book = RecipeBook::load();
    let all = book.list();
    let total = all.len();
    let project_count = all.iter().filter(|r| r.is_project_scoped).count();
    let global_count = total - project_count;
    let recipes_display = if total == 0 {
        "none".dimmed().to_string()
    } else {
        let mut parts = vec![format!("{} active", total)];
        let mut detail = Vec::new();
        if project_count > 0 {
            detail.push(format!("project: {}", project_count));
        }
        if global_count > 0 {
            detail.push(format!("global: {}", global_count));
        }
        if !detail.is_empty() {
            parts.push(format!("({})", detail.join(", ")));
        }
        parts.join(" ")
    };

    // Tracking
    let (count, saved, input) = tracking_summary(&db_path);
    let tracking_display = if count == 0 {
        "No data yet".dimmed().to_string()
    } else {
        let pct = if input > 0 {
            (saved as f64 / input as f64) * 100.0
        } else {
            0.0
        };
        let pct_str = format!("{:.1}%", pct);
        let colored_pct = if pct >= 70.0 {
            pct_str.green().to_string()
        } else if pct >= 40.0 {
            pct_str.yellow().to_string()
        } else {
            pct_str.red().to_string()
        };
        format!(
            "{} commands, {} total, {} saved ({})",
            count,
            format_compact(input),
            format_compact(saved),
            colored_pct
        )
    };

    // Hooks
    let hooks = detect_hooks();
    let hooks_display: Vec<String> = hooks
        .iter()
        .map(|h| {
            if h.installed {
                format!("{} {}", h.name, "✓".green())
            } else {
                format!("{} {}", h.name, "✗".dimmed())
            }
        })
        .collect();

    println!();
    println!("{}", "TPF Status".bold());
    println!();
    println!("  {:<11}{}", "Learn:".bold(), learn_display);
    println!("  {:<11}{}", "Recipes:".bold(), recipes_display);
    println!("  {:<11}{}", "Tracking:".bold(), tracking_display);
    println!("  {:<11}{}", "Hooks:".bold(), hooks_display.join("  "));
    println!();
    println!("  {}    Toggle learn mode", "tpf learn on/off".dimmed());
    println!("  {}         Full analytics", "tpf gain".dimmed());
    println!("  {} Generate recipes", "tpf analyze --ai".dimmed());
    println!("  {}      List recipes", "tpf recipes".dimmed());
    println!();

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_compact() {
        assert_eq!(format_compact(0), "0");
        assert_eq!(format_compact(500), "500");
        assert_eq!(format_compact(1_500), "1.5K");
        assert_eq!(format_compact(124_000), "124.0K");
        assert_eq!(format_compact(1_500_000), "1.5M");
    }

    #[test]
    fn test_codex_has_tpf() {
        assert!(!codex_has_tpf(Path::new("/nonexistent/AGENTS.md")));
    }
}
