use anyhow::Result;
use colored::*;
use std::path::Path;

use crate::tracking::Tracker;

pub fn run(
    db_path: &Path,
    _project: bool,
    history: bool,
    daily: bool,
    weekly: bool,
    tool: Option<String>,
    format: Option<String>,
    history_days: u32,
) -> Result<()> {
    let tracker = Tracker::new(db_path)?.with_history_days(history_days);
    let tool_ref = tool.as_deref();

    if format.as_deref() == Some("json") {
        return print_json(&tracker, tool_ref, history, daily, weekly);
    }

    let summary = tracker.get_summary(tool_ref)?;

    if summary.total_commands == 0 {
        println!("No commands recorded yet. Run commands through tpf to start tracking.");
        return Ok(());
    }

    // Header
    println!("{}", "═══ Token Savings Summary ═══".bold());
    if let Some(ref t) = tool {
        println!("  Tool: {}", t.cyan());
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

    // History
    if history {
        let recent = tracker.get_recent(10)?;
        if !recent.is_empty() {
            println!("{}", "── Recent Commands ──".bold());
            for r in &recent {
                println!(
                    "  {} {:30} {:>8} saved  {}",
                    &r.timestamp[..19],
                    truncate_cmd(&r.original_cmd, 30),
                    format_number(r.saved_tokens),
                    colorize_pct(r.savings_pct)
                );
            }
            println!();
        }
    }

    // Daily
    if daily {
        let days = tracker.get_by_day(tool_ref)?;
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
        let weeks = tracker.get_by_week(tool_ref)?;
        if !weeks.is_empty() {
            println!("{}", "── Weekly Savings (last 12 weeks) ──".bold());
            for (week, saved) in &weeks {
                println!("  {}  {:>8} tokens saved", week, format_number(*saved));
            }
            println!();
        }
    }

    Ok(())
}

fn print_json(
    tracker: &Tracker,
    tool: Option<&str>,
    history: bool,
    daily: bool,
    weekly: bool,
) -> Result<()> {
    let summary = tracker.get_summary(tool)?;
    let mut data = serde_json::json!({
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
    });

    if history {
        let recent = tracker.get_recent(10)?;
        data["recent"] = serde_json::json!(recent
            .iter()
            .map(|r| serde_json::json!({
                "timestamp": r.timestamp,
                "original_cmd": r.original_cmd,
                "input_tokens": r.input_tokens,
                "output_tokens": r.output_tokens,
                "saved_tokens": r.saved_tokens,
                "savings_pct": r.savings_pct,
                "llm_tool": r.llm_tool,
            }))
            .collect::<Vec<_>>());
    }

    if daily {
        let days = tracker.get_by_day(tool)?;
        data["daily"] = serde_json::json!(days
            .iter()
            .map(|(d, s)| serde_json::json!({
                "day": d, "saved_tokens": s
            }))
            .collect::<Vec<_>>());
    }

    if weekly {
        let weeks = tracker.get_by_week(tool)?;
        data["weekly"] = serde_json::json!(weeks
            .iter()
            .map(|(w, s)| serde_json::json!({
                "week": w, "saved_tokens": s
            }))
            .collect::<Vec<_>>());
    }

    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(())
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
        format!("{}...", &cmd[..max - 3])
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

    #[test]
    fn test_empty_db_message() {
        let db_path = temp_db();
        // Just verify run doesn't error on empty DB
        let result = run(&db_path, false, false, false, false, None, None, 90);
        assert!(result.is_ok());
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_seeded_db_summary() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("create tracker");
        tracker
            .record(
                "git status",
                "tpf git status",
                100,
                60,
                40,
                40.0,
                50,
                "/tmp",
                "",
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
                "/tmp",
                "",
                "stub",
            )
            .expect("record");
        drop(tracker);

        let result = run(&db_path, false, false, false, false, None, None, 90);
        assert!(result.is_ok());
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_json_format() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("create tracker");
        tracker
            .record(
                "git status",
                "tpf git status",
                100,
                60,
                40,
                40.0,
                50,
                "/tmp",
                "",
                "stub",
            )
            .expect("record");
        drop(tracker);

        let result = run(
            &db_path,
            false,
            false,
            false,
            false,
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
        let tracker = Tracker::new(&db_path).expect("create tracker");
        tracker
            .record(
                "git status",
                "tpf git status",
                100,
                60,
                40,
                40.0,
                50,
                "/tmp",
                "claude",
                "stub",
            )
            .expect("record");
        drop(tracker);

        let result = run(
            &db_path,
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
}
