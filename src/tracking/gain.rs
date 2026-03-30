//! Analytics dashboard — terminal tables and JSON export.
//!
//! Two-level pattern table: pipeline patterns (aggregate) with individual command
//! variants nested underneath. Supports filtering by tool, project, and time range.

use anyhow::Result;
use colored::*;
use std::path::Path;
use tabled::settings::object::Columns;
use tabled::settings::style::HorizontalLine;
use tabled::settings::{Alignment, Border, Modify, Style};
use tabled::{Table, Tabled};

use super::{QueryFilter, Tracker};

// ── Bar chart helpers ──

/// Renders a bracketed bar: [████████░░░░░░░░]
fn bar(pct: f64, width: usize) -> String {
    let clamped = pct.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * width as f64).round() as usize;
    let empty = width.saturating_sub(filled);
    format!("[{}{}]", "█".repeat(filled), "░".repeat(empty))
}

/// Colored bar for the summary header
fn colored_bar(pct: f64, width: usize) -> String {
    let clamped = pct.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * width as f64).round() as usize;
    let empty = width.saturating_sub(filled);
    let filled_str = "█".repeat(filled);
    let empty_str = "░".repeat(empty);
    let colored_filled = if pct >= 70.0 {
        filled_str.green()
    } else if pct >= 40.0 {
        filled_str.yellow()
    } else {
        filled_str.red()
    };
    format!("[{}{}]", colored_filled, empty_str.dimmed())
}

pub(crate) fn colorize_pct(pct: f64) -> ColoredString {
    let s = format!("{:.1}%", pct);
    if pct >= 70.0 {
        s.green()
    } else if pct >= 40.0 {
        s.yellow()
    } else {
        s.red()
    }
}

pub(crate) fn format_number(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else if n >= 1_000 {
        format!("{:.2}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn truncate_cmd(cmd: &str, max: usize) -> String {
    if cmd.len() <= max {
        cmd.to_string()
    } else {
        let target = max.saturating_sub(3);
        let boundary = cmd
            .char_indices()
            .take_while(|(i, _)| *i <= target)
            .last()
            .map(|(i, _)| i)
            .unwrap_or(0);
        format!("{}...", &cmd[..boundary])
    }
}

fn short_project_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn section_header(title: &str) {
    println!("\n {} ", title.bold());
}

fn print_pattern_table(groups: &[crate::tracking::PatternGroup]) {
    // Column widths (content, not counting padding spaces)
    const CW: usize = 32; // command/pattern
    const RW: usize = 6; // runs
    const TW: usize = 8; // total
    const SW: usize = 7; // saved
    const PW: usize = 9; // pct
    const BW: usize = 22; // bar

    let hline = |m: char, j: char, l: char, r: char| {
        let s = |w: usize| String::from(m).repeat(w + 2);
        format!(
            "{l}{}{j}{}{j}{}{j}{}{j}{}{j}{}{r}",
            s(CW),
            s(RW),
            s(TW),
            s(SW),
            s(PW),
            s(BW),
        )
    };

    let row = |cmd: &str, runs: &str, total: &str, saved: &str, pct: &str, b: &str| {
        format!(
            "│ {:<CW$} │ {:>RW$} │ {:>TW$} │ {:>SW$} │ {:>PW$} │ {:>BW$} │",
            cmd, runs, total, saved, pct, b,
        )
    };

    let thin = || hline('─', '┼', '├', '┤');
    let double = || hline('═', '╪', '╞', '╡');

    println!("{}", hline('─', '┬', '╭', '╮'));
    println!(
        "{}",
        row("Pattern", "Runs", "Total", "Saved", "Savings", "")
    );
    println!("{}", thin());

    for (gi, group) in groups.iter().enumerate() {
        if gi > 0 {
            println!("{}", double());
        }
        // Parent row
        println!(
            "{}",
            row(
                &truncate_cmd(&group.pattern, CW),
                &group.count.to_string(),
                &format_number(group.total_input_tokens),
                &format_number(group.saved_tokens),
                &format!("{:.1}%", group.avg_savings_pct),
                &bar(group.avg_savings_pct, 20),
            )
        );
        // Child rows
        if group.commands.len() > 1 {
            for cmd in &group.commands {
                println!("{}", thin());
                println!(
                    "{}",
                    row(
                        &format!("  {}", truncate_cmd(&cmd.command, CW - 2)),
                        &cmd.count.to_string(),
                        &format_number(cmd.total_input_tokens),
                        &format_number(cmd.saved_tokens),
                        &format!("{:.1}%", cmd.avg_savings_pct),
                        &bar(cmd.avg_savings_pct, 20),
                    )
                );
            }
        }
    }

    println!("{}", hline('─', '┴', '╰', '╯'));
}

// ── Table row types for tabled ──

#[derive(Tabled)]
struct TopCmdRow {
    #[tabled(rename = "Command")]
    command: String,
    #[tabled(rename = "Runs")]
    count: usize,
    #[tabled(rename = "Total")]
    total: String,
    #[tabled(rename = "Saved")]
    saved: String,
    #[tabled(rename = "Savings")]
    pct: String,
    #[tabled(rename = "")]
    bar: String,
}

#[derive(Tabled)]
struct ToolRow {
    #[tabled(rename = "Tool")]
    tool: String,
    #[tabled(rename = "Commands")]
    commands: usize,
    #[tabled(rename = "Total")]
    total: String,
    #[tabled(rename = "Saved")]
    saved: String,
    #[tabled(rename = "Savings")]
    pct: String,
    #[tabled(rename = "")]
    bar: String,
}

#[derive(Tabled)]
struct ProjectRow {
    #[tabled(rename = "Project")]
    project: String,
    #[tabled(rename = "Commands")]
    commands: usize,
    #[tabled(rename = "Total")]
    total: String,
    #[tabled(rename = "Saved")]
    saved: String,
    #[tabled(rename = "Savings")]
    pct: String,
    #[tabled(rename = "")]
    bar: String,
}

#[derive(Tabled)]
struct RecentRow {
    #[tabled(rename = "Time")]
    timestamp: String,
    #[tabled(rename = "Command")]
    command: String,
    #[tabled(rename = "Shape")]
    shape: String,
    #[tabled(rename = "Saved")]
    saved: String,
    #[tabled(rename = "Savings")]
    pct: String,
    #[tabled(rename = "Tool")]
    tool: String,
}

#[derive(Tabled)]
struct TimeRow {
    #[tabled(rename = "Period")]
    period: String,
    #[tabled(rename = "Saved")]
    saved: String,
    #[tabled(rename = "")]
    bar: String,
}

#[derive(Tabled)]
struct CategoryRow {
    #[tabled(rename = "Category")]
    category: String,
    #[tabled(rename = "Commands")]
    commands: usize,
    #[tabled(rename = "Total")]
    total: String,
    #[tabled(rename = "Saved")]
    saved: String,
    #[tabled(rename = "Savings")]
    pct: String,
    #[tabled(rename = "")]
    bar: String,
}

#[derive(Tabled)]
struct MatrixRow {
    #[tabled(rename = "Project")]
    project: String,
    #[tabled(rename = "Tool")]
    tool: String,
    #[tabled(rename = "Commands")]
    commands: usize,
    #[tabled(rename = "Total")]
    total: String,
    #[tabled(rename = "Saved")]
    saved: String,
    #[tabled(rename = "Savings")]
    pct: String,
}

fn styled_table<T: Tabled>(rows: Vec<T>) -> Table {
    let mut table = Table::new(rows);
    table
        .with(
            Style::modern()
                .frame(Border::inherit(Style::rounded()))
                .horizontals([(1, HorizontalLine::inherit(Style::modern()))]),
        )
        .with(Modify::new(Columns::new(1..)).with(Alignment::right()));
    table
}

// ── Main entry ──

#[allow(clippy::too_many_arguments)]
pub fn run(
    db_path: &Path,
    project: Option<String>,
    history: bool,
    daily: bool,
    weekly: bool,
    monthly: bool,
    show_all: bool,
    tool: Option<String>,
    format: Option<String>,
    history_days: u32,
) -> Result<()> {
    let tracker = Tracker::new(db_path)?.with_history_days(history_days);

    let project_path = match project {
        Some(ref p) if p == "." => Some(
            std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        Some(ref p) => {
            // Resolve to absolute if it looks like a path
            let path = std::path::Path::new(p);
            if path.exists() {
                Some(
                    path.canonicalize()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| p.clone()),
                )
            } else {
                // Treat as a substring match — find projects containing this name
                Some(p.clone())
            }
        }
        None => None,
    };
    let filter = QueryFilter::new()
        .with_tool(tool.clone())
        .with_project(project_path.clone());

    if format.as_deref() == Some("json") {
        return print_json(&tracker, &filter, history, daily, weekly, monthly, show_all);
    }

    let summary = tracker.get_summary(&filter)?;

    if summary.total_commands == 0 {
        println!(
            "{}",
            "No commands recorded yet. Run commands through tpf to start tracking.".dimmed()
        );
        return Ok(());
    }

    // ── Summary box ──
    const BOX_W: usize = 38;
    let top = format!("╔{}╗", "═".repeat(BOX_W));
    let mid = format!("║{:^BOX_W$}║", "TPF Token Savings Dashboard");
    let bot = format!("╚{}╝", "═".repeat(BOX_W));
    println!();
    println!("  {}", top.bright_blue());
    println!("  {}", mid.bold().bright_blue());
    println!("  {}", bot.bright_blue());

    if tool.is_some() || project_path.is_some() {
        if let Some(ref t) = tool {
            println!("  Filter: tool = {}", t.cyan());
        }
        if let Some(ref p) = project_path {
            println!("  Filter: project = {}", truncate_cmd(p, 50).cyan());
        }
    }

    println!();
    println!("  Commands   {}", summary.total_commands.to_string().bold());
    println!(
        "  Input      {} tokens",
        format_number(summary.total_input_tokens)
    );
    println!(
        "  Output     {} tokens",
        format_number(summary.total_output_tokens)
    );
    println!(
        "  Saved      {}",
        format_number(summary.total_saved_tokens).green().bold()
    );
    println!(
        "  Savings    {} {}",
        colorize_pct(summary.overall_savings_pct).bold(),
        colored_bar(summary.overall_savings_pct, 25)
    );

    // ── Top Patterns (2-level: pattern → commands) ──
    let groups = tracker.get_patterns_grouped(&filter, 10, 3)?;
    if !groups.is_empty() {
        section_header("Top Patterns by Token Volume");
        print_pattern_table(&groups);
    }

    // ── By LLM Tool ──
    if tool.is_none() {
        let tools = tracker.get_by_tool(&filter)?;
        if !tools.is_empty() {
            section_header("By LLM Tool");
            let rows: Vec<ToolRow> = tools
                .iter()
                .map(|t| ToolRow {
                    tool: if t.tool.is_empty() {
                        "(direct)".to_string()
                    } else {
                        t.tool.clone()
                    },
                    commands: t.total_commands,
                    total: format_number(t.total_input_tokens),
                    saved: format_number(t.total_saved_tokens),
                    pct: format!("{:.1}%", t.avg_savings_pct),
                    bar: bar(t.avg_savings_pct, 20),
                })
                .collect();
            println!("{}", styled_table(rows));
        }
    }

    // ── By Model ──
    let models = tracker.get_by_model(&filter)?;
    if !models.is_empty() {
        section_header("By Model");
        let rows: Vec<ToolRow> = models
            .iter()
            .map(|m| ToolRow {
                tool: if m.model.is_empty() {
                    "(unknown)".to_string()
                } else {
                    m.model.clone()
                },
                commands: m.total_commands,
                total: format_number(m.total_input_tokens),
                saved: format_number(m.total_saved_tokens),
                pct: format!("{:.1}%", m.avg_savings_pct),
                bar: bar(m.avg_savings_pct, 20),
            })
            .collect();
        println!("{}", styled_table(rows));
    }

    // ── By Project ──
    if project_path.is_none() {
        let projects = tracker.get_by_project(&filter)?;
        if !projects.is_empty() {
            section_header("By Project");
            let rows: Vec<ProjectRow> = projects
                .iter()
                .map(|p| ProjectRow {
                    project: short_project_name(&p.project),
                    commands: p.total_commands,
                    total: format_number(p.total_input_tokens),
                    saved: format_number(p.total_saved_tokens),
                    pct: format!("{:.1}%", p.avg_savings_pct),
                    bar: bar(p.avg_savings_pct, 20),
                })
                .collect();
            println!("{}", styled_table(rows));
        }
    }

    // ── Extended breakdowns (--all) ──
    if show_all {
        // Show base command grouping (complements the pipeline pattern view)
        if !summary.top_commands.is_empty() {
            section_header("By Base Command");
            let rows: Vec<TopCmdRow> = summary
                .top_commands
                .iter()
                .map(|c| TopCmdRow {
                    command: truncate_cmd(&c.command, 30),
                    count: c.count,
                    total: format_number(c.total_input_tokens),
                    saved: format_number(c.saved_tokens),
                    pct: format!("{:.1}%", c.avg_savings_pct),
                    bar: bar(c.avg_savings_pct, 20),
                })
                .collect();
            println!("{}", styled_table(rows));
        }

        let categories = tracker.get_by_category(&filter)?;
        if !categories.is_empty() {
            section_header("By Category");
            let rows: Vec<CategoryRow> = categories
                .iter()
                .map(|c| CategoryRow {
                    category: c.category.clone(),
                    commands: c.total_commands,
                    total: format_number(c.total_input_tokens),
                    saved: format_number(c.total_saved_tokens),
                    pct: format!("{:.1}%", c.avg_savings_pct),
                    bar: bar(c.avg_savings_pct, 20),
                })
                .collect();
            println!("{}", styled_table(rows));
        }

        let filter_types = tracker.get_by_filter_type(&filter)?;
        if !filter_types.is_empty() {
            section_header("By Filter Type");
            let rows: Vec<CategoryRow> = filter_types
                .iter()
                .map(|ft| CategoryRow {
                    category: ft.filter_type.clone(),
                    commands: ft.total_commands,
                    total: format_number(ft.total_input_tokens),
                    saved: format_number(ft.total_saved_tokens),
                    pct: format!("{:.1}%", ft.avg_savings_pct),
                    bar: bar(ft.avg_savings_pct, 12),
                })
                .collect();
            println!("{}", styled_table(rows));
        }

        let exec = tracker.get_exec_time_stats(&filter)?;
        if exec.total_ms > 0 {
            section_header("Execution Time");
            println!("  Total  {}ms", format_number(exec.total_ms as usize));
            println!("  Avg    {:.0}ms", exec.avg_ms);
            println!("  P95    {}ms", exec.p95_ms);
            println!("  Range  {}ms – {}ms", exec.min_ms, exec.max_ms);
        }

        let matrix = tracker.get_project_tool_matrix(&filter)?;
        if !matrix.is_empty() {
            section_header("Project x Tool");
            let rows: Vec<MatrixRow> = matrix
                .iter()
                .map(|e| MatrixRow {
                    project: short_project_name(&e.project),
                    tool: if e.tool.is_empty() {
                        "(direct)".to_string()
                    } else {
                        e.tool.clone()
                    },
                    commands: e.total_commands,
                    total: format_number(e.total_input_tokens),
                    saved: format_number(e.total_saved_tokens),
                    pct: format!("{:.1}%", e.avg_savings_pct),
                })
                .collect();
            println!("{}", styled_table(rows));
        }

        let cumulative = tracker.get_cumulative(&filter)?;
        if cumulative.len() > 1 {
            section_header("Cumulative Savings");
            let max_cum = cumulative
                .iter()
                .map(|e| e.cumulative_saved)
                .max()
                .unwrap_or(1)
                .max(1);
            let start = cumulative.len().saturating_sub(14);
            let rows: Vec<TimeRow> = cumulative[start..]
                .iter()
                .map(|e| TimeRow {
                    period: e.day.clone(),
                    saved: format_number(e.cumulative_saved),
                    bar: bar(e.cumulative_saved as f64 / max_cum as f64 * 100.0, 20),
                })
                .collect();
            println!("{}", styled_table(rows));
        }
    }

    // ── History ──
    if history {
        let recent = tracker.get_recent(10, &filter)?;
        if !recent.is_empty() {
            section_header("Recent Commands");
            let rows: Vec<RecentRow> = recent
                .iter()
                .map(|r| RecentRow {
                    timestamp: r.timestamp.get(5..16).unwrap_or(&r.timestamp).to_string(),
                    command: truncate_cmd(&r.original_cmd, 28),
                    shape: if r.injected_profile.is_empty() {
                        "-".to_string()
                    } else {
                        truncate_cmd(&r.injected_profile, 18)
                    },
                    saved: format_number(r.saved_tokens),
                    pct: format!("{:.1}%", r.savings_pct),
                    tool: if r.llm_tool.is_empty() {
                        "-".to_string()
                    } else {
                        r.llm_tool.clone()
                    },
                })
                .collect();
            println!("{}", styled_table(rows));
        }
    }

    // ── Daily ──
    if daily {
        let days = tracker.get_by_day(&filter)?;
        if !days.is_empty() {
            section_header("Daily Savings (last 30 days)");
            let max_saved = days.iter().map(|(_, s)| *s).max().unwrap_or(1).max(1);
            let rows: Vec<TimeRow> = days
                .iter()
                .map(|(day, saved)| TimeRow {
                    period: day.clone(),
                    saved: format_number(*saved),
                    bar: bar(*saved as f64 / max_saved as f64 * 100.0, 20),
                })
                .collect();
            println!("{}", styled_table(rows));
        }
    }

    // ── Weekly ──
    if weekly {
        let weeks = tracker.get_by_week(&filter)?;
        if !weeks.is_empty() {
            section_header("Weekly Savings (last 12 weeks)");
            let max_saved = weeks.iter().map(|(_, s)| *s).max().unwrap_or(1).max(1);
            let rows: Vec<TimeRow> = weeks
                .iter()
                .map(|(week, saved)| TimeRow {
                    period: week.clone(),
                    saved: format_number(*saved),
                    bar: bar(*saved as f64 / max_saved as f64 * 100.0, 20),
                })
                .collect();
            println!("{}", styled_table(rows));
        }
    }

    // ── Monthly ──
    if monthly {
        let months = tracker.get_by_month(&filter)?;
        if !months.is_empty() {
            section_header("Monthly Savings (last 12 months)");
            let max_saved = months.iter().map(|(_, s)| *s).max().unwrap_or(1).max(1);
            let rows: Vec<TimeRow> = months
                .iter()
                .map(|(month, saved)| TimeRow {
                    period: month.clone(),
                    saved: format_number(*saved),
                    bar: bar(*saved as f64 / max_saved as f64 * 100.0, 20),
                })
                .collect();
            println!("{}", styled_table(rows));
        }
    }

    println!();
    Ok(())
}

// ── JSON output (unchanged) ──

#[allow(clippy::too_many_arguments)]
fn print_json(
    tracker: &Tracker,
    filter: &QueryFilter,
    history: bool,
    daily: bool,
    weekly: bool,
    monthly: bool,
    show_all: bool,
) -> Result<()> {
    let summary = tracker.get_summary(filter)?;
    let groups = tracker.get_patterns_grouped(filter, 10, 5)?;
    let tools = tracker.get_by_tool(filter)?;
    let models = tracker.get_by_model(filter)?;
    let projects = tracker.get_by_project(filter)?;

    let mut data = serde_json::json!({
        "version": 1,
        "total_commands": summary.total_commands,
        "total_input_tokens": summary.total_input_tokens,
        "total_output_tokens": summary.total_output_tokens,
        "total_saved_tokens": summary.total_saved_tokens,
        "overall_savings_pct": summary.overall_savings_pct,
        "top_patterns": groups.iter().map(|g| serde_json::json!({
            "pattern": g.pattern,
            "count": g.count,
            "total_input_tokens": g.total_input_tokens,
            "saved_tokens": g.saved_tokens,
            "avg_savings_pct": g.avg_savings_pct,
            "commands": g.commands.iter().map(|c| serde_json::json!({
                "command": c.command,
                "count": c.count,
                "total_input_tokens": c.total_input_tokens,
                "saved_tokens": c.saved_tokens,
                "avg_savings_pct": c.avg_savings_pct,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "by_tool": tools.iter().map(|t| serde_json::json!({
            "tool": t.tool,
            "total_commands": t.total_commands,
            "total_input_tokens": t.total_input_tokens,
            "total_saved_tokens": t.total_saved_tokens,
            "avg_savings_pct": t.avg_savings_pct,
        })).collect::<Vec<_>>(),
        "by_model": models.iter().map(|m| serde_json::json!({
            "model": m.model,
            "total_commands": m.total_commands,
            "total_input_tokens": m.total_input_tokens,
            "total_saved_tokens": m.total_saved_tokens,
            "avg_savings_pct": m.avg_savings_pct,
        })).collect::<Vec<_>>(),
        "by_project": projects.iter().map(|p| serde_json::json!({
            "project": p.project,
            "total_commands": p.total_commands,
            "total_input_tokens": p.total_input_tokens,
            "total_saved_tokens": p.total_saved_tokens,
            "avg_savings_pct": p.avg_savings_pct,
        })).collect::<Vec<_>>(),
    });

    if let Some(ref t) = filter.tool {
        data["filter_tool"] = serde_json::json!(t);
    }
    if let Some(ref p) = filter.project {
        data["filter_project"] = serde_json::json!(p);
    }

    if show_all {
        let categories = tracker.get_by_category(filter)?;
        data["by_category"] = serde_json::json!(categories
            .iter()
            .map(|c| serde_json::json!({
                "category": c.category,
                "total_commands": c.total_commands,
                "total_input_tokens": c.total_input_tokens,
                "total_saved_tokens": c.total_saved_tokens,
                "avg_savings_pct": c.avg_savings_pct,
            }))
            .collect::<Vec<_>>());

        let filter_types = tracker.get_by_filter_type(filter)?;
        data["by_filter_type"] = serde_json::json!(filter_types
            .iter()
            .map(|ft| serde_json::json!({
                "filter_type": ft.filter_type,
                "total_commands": ft.total_commands,
                "total_input_tokens": ft.total_input_tokens,
                "total_saved_tokens": ft.total_saved_tokens,
                "avg_savings_pct": ft.avg_savings_pct,
            }))
            .collect::<Vec<_>>());

        let exec = tracker.get_exec_time_stats(filter)?;
        data["exec_time"] = serde_json::json!({
            "total_ms": exec.total_ms,
            "avg_ms": exec.avg_ms,
            "min_ms": exec.min_ms,
            "max_ms": exec.max_ms,
            "p95_ms": exec.p95_ms,
        });

        let matrix = tracker.get_project_tool_matrix(filter)?;
        data["project_tool_matrix"] = serde_json::json!(matrix
            .iter()
            .map(|e| serde_json::json!({
                "project": e.project,
                "tool": e.tool,
                "total_commands": e.total_commands,
                "total_input_tokens": e.total_input_tokens,
                "total_saved_tokens": e.total_saved_tokens,
                "avg_savings_pct": e.avg_savings_pct,
            }))
            .collect::<Vec<_>>());

        let cumulative = tracker.get_cumulative(filter)?;
        data["cumulative"] = serde_json::json!(cumulative
            .iter()
            .map(|e| serde_json::json!({
                "day": e.day,
                "daily_saved": e.daily_saved,
                "cumulative_saved": e.cumulative_saved,
            }))
            .collect::<Vec<_>>());
    }

    if history {
        let recent = tracker.get_recent(10, filter)?;
        data["recent"] = serde_json::json!(recent
            .iter()
            .map(|r| serde_json::json!({
                "timestamp": r.timestamp,
                "original_cmd": r.original_cmd,
                "effective_cmd": r.effective_cmd,
                "injected_profile": r.injected_profile,
                "input_tokens": r.input_tokens,
                "output_tokens": r.output_tokens,
                "saved_tokens": r.saved_tokens,
                "savings_pct": r.savings_pct,
                "exec_time_ms": r.exec_time_ms,
                "llm_tool": r.llm_tool,
                "llm_model": r.llm_model,
                "filter_type": r.filter_type,
                "project_path": r.project_path,
            }))
            .collect::<Vec<_>>());
    }

    if daily {
        let days = tracker.get_by_day(filter)?;
        data["daily"] = serde_json::json!(days
            .iter()
            .map(|(d, s)| serde_json::json!({ "day": d, "saved_tokens": s }))
            .collect::<Vec<_>>());
    }

    if weekly {
        let weeks = tracker.get_by_week(filter)?;
        data["weekly"] = serde_json::json!(weeks
            .iter()
            .map(|(w, s)| serde_json::json!({ "week": w, "saved_tokens": s }))
            .collect::<Vec<_>>());
    }

    if monthly {
        let months = tracker.get_by_month(filter)?;
        data["monthly"] = serde_json::json!(months
            .iter()
            .map(|(m, s)| serde_json::json!({ "month": m, "saved_tokens": s }))
            .collect::<Vec<_>>());
    }

    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracking::Tracker;
    use std::path::PathBuf;

    fn temp_db() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tpf_gain_test_{}_{}", std::process::id(), id));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir.join("test.db")
    }

    fn seed_db(db_path: &Path) {
        let tracker = Tracker::new(db_path).expect("create tracker");
        tracker
            .record(
                "git status",
                "tpf git status",
                100,
                60,
                40,
                40.0,
                50,
                "/proj/a",
                "claude",
                "opus",
                "stub",
            )
            .expect("record");
        tracker
            .record(
                "cargo test",
                "tpf cargo test",
                200,
                80,
                120,
                60.0,
                100,
                "/proj/b",
                "gemini",
                "pro",
                "stub",
            )
            .expect("record");
        tracker
            .record(
                "ls -la",
                "tpf ls -la",
                50,
                40,
                10,
                20.0,
                5,
                "/proj/a",
                "claude",
                "opus",
                "stub",
            )
            .expect("record");
        tracker
            .record(
                "python x.py",
                "tpf python x.py",
                300,
                300,
                0,
                0.0,
                200,
                "/proj/a",
                "codex",
                "",
                "passthrough",
            )
            .expect("record");
    }

    #[test]
    fn test_empty_db_message() {
        let db_path = temp_db();
        let result = run(
            &db_path, None, false, false, false, false, false, None, None, 90,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_seeded_db_summary() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path, None, false, false, false, false, false, None, None, 90,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_all_flag_shows_everything() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(&db_path, None, true, true, true, true, true, None, None, 90);
        assert!(result.is_ok());
    }

    #[test]
    fn test_json_format_with_all() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path,
            None,
            true,
            true,
            true,
            true,
            true,
            None,
            Some("json".to_string()),
            90,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_tool_filter() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path,
            None,
            false,
            false,
            false,
            false,
            false,
            Some("claude".to_string()),
            None,
            90,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_project_filter() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("create tracker");
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        tracker
            .record(
                "git status",
                "tpf git status",
                100,
                60,
                40,
                40.0,
                50,
                &cwd,
                "claude",
                "sonnet",
                "stub",
            )
            .expect("record");
        drop(tracker);
        let result = run(
            &db_path,
            Some(".".to_string()),
            false,
            false,
            false,
            false,
            false,
            None,
            None,
            90,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_large_token_savings() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("create tracker");
        tracker
            .record(
                "big cmd",
                "tpf big cmd",
                1_000_000,
                0,
                1_000_000,
                100.0,
                10,
                "/tmp",
                "",
                "",
                "stub",
            )
            .expect("record");
        drop(tracker);
        let result = run(
            &db_path, None, false, false, false, false, false, None, None, 90,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_monthly_breakdown() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path, None, false, false, false, true, false, None, None, 90,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_bar_chart() {
        assert_eq!(bar(0.0, 10), "[░░░░░░░░░░]");
        assert_eq!(bar(100.0, 10), "[██████████]");
        let half = bar(50.0, 10);
        assert!(half.starts_with('[') && half.ends_with(']'));
        assert!(half.contains('█'));
        assert!(half.contains('░'));
        // Clamped
        assert_eq!(bar(150.0, 10), "[██████████]");
    }
}
