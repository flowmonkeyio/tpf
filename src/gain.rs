use anyhow::Result;
use colored::*;
use std::path::Path;

use crate::tracking::{QueryFilter, Tracker};

#[allow(clippy::too_many_arguments)]
pub fn run(
    db_path: &Path,
    project: bool,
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

    let project_path = if project {
        Some(
            std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )
    } else {
        None
    };
    let filter = QueryFilter::new()
        .with_tool(tool.clone())
        .with_project(project_path.clone());

    if format.as_deref() == Some("json") {
        return print_json(&tracker, &filter, history, daily, weekly, monthly, show_all);
    }

    let summary = tracker.get_summary(&filter)?;

    if summary.total_commands == 0 {
        println!("No commands recorded yet. Run commands through tpf to start tracking.");
        return Ok(());
    }

    // Header
    println!("{}", "═══ Token Savings Summary ═══".bold());
    if let Some(ref t) = tool {
        println!("  Tool:    {}", t.cyan());
    }
    if let Some(ref p) = project_path {
        println!("  Project: {}", truncate_cmd(p, 50).cyan());
    }
    println!();

    // Totals
    println!(
        "  Commands tracked: {}",
        summary.total_commands.to_string().bold()
    );
    println!(
        "  Input tokens:     {}",
        format_number(summary.total_input_tokens)
    );
    println!(
        "  Output tokens:    {}",
        format_number(summary.total_output_tokens)
    );
    println!(
        "  Tokens saved:     {}",
        format_number(summary.total_saved_tokens).green()
    );
    println!(
        "  Overall savings:  {}",
        colorize_pct(summary.overall_savings_pct)
    );
    println!();

    // Top commands
    if !summary.top_commands.is_empty() {
        println!("{}", "── Top Commands by Savings ──".bold());
        for cmd in &summary.top_commands {
            println!(
                "  {:30} {:>5}x  {:>8} tokens  {}",
                truncate_cmd(&cmd.command, 30),
                cmd.count,
                format_number(cmd.saved_tokens),
                colorize_pct(cmd.avg_savings_pct)
            );
        }
        println!();
    }

    // Per-tool breakdown (only when not already filtered by tool)
    if tool.is_none() {
        let tools = tracker.get_by_tool(&filter)?;
        if !tools.is_empty() {
            println!("{}", "── By LLM Tool ──".bold());
            for t in &tools {
                println!(
                    "  {:12} {:>5} cmds  {:>8} tokens saved  {}",
                    t.tool,
                    t.total_commands,
                    format_number(t.total_saved_tokens),
                    colorize_pct(t.avg_savings_pct)
                );
            }
            println!();
        }
    }

    // Per-model breakdown
    let models = tracker.get_by_model(&filter)?;
    if !models.is_empty() {
        println!("{}", "── By Model ──".bold());
        for m in &models {
            println!(
                "  {:20} {:>5} cmds  {:>8} tokens saved  {}",
                m.model,
                m.total_commands,
                format_number(m.total_saved_tokens),
                colorize_pct(m.avg_savings_pct)
            );
        }
        println!();
    }

    // Per-project breakdown (only when not already filtered by project)
    if !project {
        let projects = tracker.get_by_project(&filter)?;
        if !projects.is_empty() {
            println!("{}", "── By Project ──".bold());
            for p in &projects {
                let name = short_project_name(&p.project);
                println!(
                    "  {:30} {:>5} cmds  {:>8} tokens saved  {}",
                    truncate_cmd(&name, 30),
                    p.total_commands,
                    format_number(p.total_saved_tokens),
                    colorize_pct(p.avg_savings_pct)
                );
            }
            println!();
        }
    }

    // By category
    if show_all {
        let categories = tracker.get_by_category(&filter)?;
        if !categories.is_empty() {
            println!("{}", "── By Category ──".bold());
            for c in &categories {
                println!(
                    "  {:12} {:>5} cmds  {:>8} tokens saved  {}",
                    c.category,
                    c.total_commands,
                    format_number(c.total_saved_tokens),
                    colorize_pct(c.avg_savings_pct)
                );
            }
            println!();
        }

        // By filter type
        let filter_types = tracker.get_by_filter_type(&filter)?;
        if !filter_types.is_empty() {
            println!("{}", "── By Filter Type ──".bold());
            for ft in &filter_types {
                println!(
                    "  {:15} {:>5} cmds  {:>8} tokens saved  {}",
                    ft.filter_type,
                    ft.total_commands,
                    format_number(ft.total_saved_tokens),
                    colorize_pct(ft.avg_savings_pct)
                );
            }
            println!();
        }

        // Exec time stats
        let exec = tracker.get_exec_time_stats(&filter)?;
        if exec.total_ms > 0 {
            println!("{}", "── Execution Time ──".bold());
            println!("  Total:  {}ms", exec.total_ms);
            println!("  Avg:    {:.0}ms", exec.avg_ms);
            println!("  Min:    {}ms", exec.min_ms);
            println!("  Max:    {}ms", exec.max_ms);
            println!("  P95:    {}ms", exec.p95_ms);
            println!();
        }

        // Project × Tool matrix
        let matrix = tracker.get_project_tool_matrix(&filter)?;
        if !matrix.is_empty() {
            println!("{}", "── Project × Tool Matrix ──".bold());
            for entry in &matrix {
                let proj_name = short_project_name(&entry.project);
                println!(
                    "  {:20} {:>8}  {:>5} cmds  {:>8} tokens  {}",
                    truncate_cmd(&proj_name, 20),
                    entry.tool,
                    entry.total_commands,
                    format_number(entry.total_saved_tokens),
                    colorize_pct(entry.avg_savings_pct)
                );
            }
            println!();
        }

        // Cumulative
        let cumulative = tracker.get_cumulative(&filter)?;
        if cumulative.len() > 1 {
            println!("{}", "── Cumulative Savings ──".bold());
            // Show last 14 entries for readability
            let start = if cumulative.len() > 14 {
                cumulative.len() - 14
            } else {
                0
            };
            for entry in &cumulative[start..] {
                println!(
                    "  {}  {:>8} daily  {:>10} total",
                    entry.day,
                    format_number(entry.daily_saved),
                    format_number(entry.cumulative_saved)
                );
            }
            println!();
        }
    }

    // History
    if history {
        let recent = tracker.get_recent(10, &filter)?;
        if !recent.is_empty() {
            println!("{}", "── Recent Commands ──".bold());
            for r in &recent {
                let tool_tag = if r.llm_tool.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", r.llm_tool)
                };
                println!(
                    "  {} {:30} {:>8} saved  {}{}",
                    r.timestamp.get(..19).unwrap_or(&r.timestamp),
                    truncate_cmd(&r.original_cmd, 30),
                    format_number(r.saved_tokens),
                    colorize_pct(r.savings_pct),
                    tool_tag
                );
            }
            println!();
        }
    }

    // Daily
    if daily {
        let days = tracker.get_by_day(&filter)?;
        if !days.is_empty() {
            println!("{}", "── Daily Savings (last 30 days) ──".bold());
            for (day, saved) in &days {
                println!("  {}  {:>8} tokens saved", day, format_number(*saved));
            }
            println!();
        }
    }

    // Weekly
    if weekly {
        let weeks = tracker.get_by_week(&filter)?;
        if !weeks.is_empty() {
            println!("{}", "── Weekly Savings (last 12 weeks) ──".bold());
            for (week, saved) in &weeks {
                println!("  {}  {:>8} tokens saved", week, format_number(*saved));
            }
            println!();
        }
    }

    // Monthly
    if monthly {
        let months = tracker.get_by_month(&filter)?;
        if !months.is_empty() {
            println!("{}", "── Monthly Savings (last 12 months) ──".bold());
            for (month, saved) in &months {
                println!("  {}     {:>8} tokens saved", month, format_number(*saved));
            }
            println!();
        }
    }

    Ok(())
}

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
        "top_commands": summary.top_commands.iter().map(|c| serde_json::json!({
            "command": c.command,
            "count": c.count,
            "saved_tokens": c.saved_tokens,
            "avg_savings_pct": c.avg_savings_pct,
        })).collect::<Vec<_>>(),
        "by_tool": tools.iter().map(|t| serde_json::json!({
            "tool": t.tool,
            "total_commands": t.total_commands,
            "total_saved_tokens": t.total_saved_tokens,
            "avg_savings_pct": t.avg_savings_pct,
        })).collect::<Vec<_>>(),
        "by_model": models.iter().map(|m| serde_json::json!({
            "model": m.model,
            "total_commands": m.total_commands,
            "total_saved_tokens": m.total_saved_tokens,
            "avg_savings_pct": m.avg_savings_pct,
        })).collect::<Vec<_>>(),
        "by_project": projects.iter().map(|p| serde_json::json!({
            "project": p.project,
            "total_commands": p.total_commands,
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

fn short_project_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn colorize_pct(pct: f64) -> ColoredString {
    let s = format!("{:.1}%", pct);
    if pct >= 70.0 {
        s.green()
    } else if pct >= 40.0 {
        s.yellow()
    } else {
        s.red()
    }
}

fn format_number(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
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
            &db_path, false, false, false, false, false, false, None, None, 90,
        );
        assert!(result.is_ok());
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_seeded_db_summary() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path, false, false, false, false, false, false, None, None, 90,
        );
        assert!(result.is_ok());
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_all_flag_shows_everything() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path, false, true, true, true, true, true, None, None, 90,
        );
        assert!(result.is_ok());
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_json_format_with_all() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path,
            false,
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
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_tool_filter() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path,
            false,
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
        std::fs::remove_file(&db_path).ok();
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
            &db_path, true, false, false, false, false, false, None, None, 90,
        );
        assert!(result.is_ok());
        std::fs::remove_file(&db_path).ok();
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
            &db_path, false, false, false, false, false, false, None, None, 90,
        );
        assert!(result.is_ok());
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_monthly_breakdown() {
        let db_path = temp_db();
        seed_db(&db_path);
        let result = run(
            &db_path, false, false, false, false, true, false, None, None, 90,
        );
        assert!(result.is_ok());
        std::fs::remove_file(&db_path).ok();
    }
}
