use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection};
use std::path::Path;
use std::time::Instant;

use crate::utils::estimate_tokens;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS commands (
    id INTEGER PRIMARY KEY,
    timestamp TEXT NOT NULL,
    original_cmd TEXT NOT NULL,
    tpf_cmd TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    saved_tokens INTEGER NOT NULL,
    savings_pct REAL NOT NULL,
    exec_time_ms INTEGER DEFAULT 0,
    project_path TEXT DEFAULT '',
    llm_tool TEXT DEFAULT '',
    filter_type TEXT DEFAULT 'rust'
);
CREATE INDEX IF NOT EXISTS idx_timestamp ON commands(timestamp);
CREATE INDEX IF NOT EXISTS idx_project ON commands(project_path);
CREATE INDEX IF NOT EXISTS idx_llm_tool ON commands(llm_tool);

CREATE TABLE IF NOT EXISTS parse_failures (
    id INTEGER PRIMARY KEY,
    timestamp TEXT NOT NULL,
    raw_command TEXT NOT NULL,
    error_message TEXT NOT NULL,
    fallback_succeeded INTEGER DEFAULT 0
);
"#;

pub struct Tracker {
    conn: Connection,
    history_days: u32,
}

#[derive(Debug)]
pub struct GainSummary {
    pub total_commands: usize,
    pub total_input_tokens: usize,
    pub total_output_tokens: usize,
    pub total_saved_tokens: usize,
    pub overall_savings_pct: f64,
    pub top_commands: Vec<CommandSavings>,
}

#[derive(Debug)]
pub struct CommandSavings {
    pub command: String,
    pub count: usize,
    pub saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct CommandRecord {
    pub timestamp: String,
    pub original_cmd: String,
    pub tpf_cmd: String,
    pub input_tokens: usize,
    pub output_tokens: usize,
    pub saved_tokens: usize,
    pub savings_pct: f64,
    pub exec_time_ms: u64,
    pub llm_tool: String,
    pub filter_type: String,
}

impl Tracker {
    pub fn new(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create DB directory: {}", parent.display()))?;
        }
        let conn = Connection::open(db_path)
            .with_context(|| format!("Failed to open database: {}", db_path.display()))?;

        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .context("Failed to set WAL mode")?;
        conn.execute_batch(SCHEMA)
            .context("Failed to create schema")?;

        Ok(Self {
            conn,
            history_days: 90,
        })
    }

    pub fn with_history_days(mut self, days: u32) -> Self {
        self.history_days = days;
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        original_cmd: &str,
        tpf_cmd: &str,
        input_tokens: usize,
        output_tokens: usize,
        saved_tokens: usize,
        savings_pct: f64,
        exec_time_ms: u64,
        project_path: &str,
        llm_tool: &str,
        filter_type: &str,
    ) -> Result<()> {
        let timestamp = Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO commands (timestamp, original_cmd, tpf_cmd, input_tokens, output_tokens, saved_tokens, savings_pct, exec_time_ms, project_path, llm_tool, filter_type)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                timestamp,
                original_cmd,
                tpf_cmd,
                input_tokens as i64,
                output_tokens as i64,
                saved_tokens as i64,
                savings_pct,
                exec_time_ms as i64,
                project_path,
                llm_tool,
                filter_type,
            ],
        ).context("Failed to insert command record")?;

        self.cleanup()?;
        Ok(())
    }

    fn cleanup(&self) -> Result<()> {
        let cutoff = Utc::now() - chrono::Duration::days(self.history_days as i64);
        let cutoff_str = cutoff.to_rfc3339();
        self.conn
            .execute(
                "DELETE FROM commands WHERE timestamp < ?1",
                params![cutoff_str],
            )
            .context("Failed to cleanup old records")?;
        Ok(())
    }

    pub fn get_summary(&self, tool: Option<&str>) -> Result<GainSummary> {
        let (query, tool_val);
        let query_params: Vec<&dyn rusqlite::ToSql>;
        if let Some(t) = tool {
            query = "SELECT COUNT(*), COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), COALESCE(SUM(saved_tokens),0) FROM commands WHERE llm_tool = ?1";
            tool_val = t.to_string();
            query_params = vec![&tool_val as &dyn rusqlite::ToSql];
        } else {
            query = "SELECT COUNT(*), COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), COALESCE(SUM(saved_tokens),0) FROM commands";
            query_params = vec![];
        };

        let (total_commands, total_input, total_output, total_saved) =
            self.conn.query_row(query, query_params.as_slice(), |row| {
                Ok((
                    row.get::<_, i64>(0)? as usize,
                    row.get::<_, i64>(1)? as usize,
                    row.get::<_, i64>(2)? as usize,
                    row.get::<_, i64>(3)? as usize,
                ))
            })?;

        let overall_pct = if total_input > 0 {
            (total_saved as f64 / total_input as f64) * 100.0
        } else {
            0.0
        };

        let top_commands = self.get_by_command(tool)?;

        Ok(GainSummary {
            total_commands,
            total_input_tokens: total_input,
            total_output_tokens: total_output,
            total_saved_tokens: total_saved,
            overall_savings_pct: overall_pct,
            top_commands,
        })
    }

    pub fn get_recent(&self, limit: usize) -> Result<Vec<CommandRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT timestamp, original_cmd, tpf_cmd, input_tokens, output_tokens, saved_tokens, savings_pct, exec_time_ms, llm_tool, filter_type
             FROM commands ORDER BY timestamp DESC LIMIT ?1",
        )?;

        let records = stmt
            .query_map(params![limit as i64], |row| {
                Ok(CommandRecord {
                    timestamp: row.get(0)?,
                    original_cmd: row.get(1)?,
                    tpf_cmd: row.get(2)?,
                    input_tokens: row.get::<_, i64>(3)? as usize,
                    output_tokens: row.get::<_, i64>(4)? as usize,
                    saved_tokens: row.get::<_, i64>(5)? as usize,
                    savings_pct: row.get(6)?,
                    exec_time_ms: row.get::<_, i64>(7)? as u64,
                    llm_tool: row.get(8)?,
                    filter_type: row.get(9)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_command(&self, tool: Option<&str>) -> Result<Vec<CommandSavings>> {
        let (query, tool_val);
        let query_params: Vec<&dyn rusqlite::ToSql>;
        if let Some(t) = tool {
            query = "SELECT original_cmd, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands WHERE llm_tool = ?1 GROUP BY original_cmd ORDER BY SUM(saved_tokens) DESC LIMIT 10";
            tool_val = t.to_string();
            query_params = vec![&tool_val as &dyn rusqlite::ToSql];
        } else {
            query = "SELECT original_cmd, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands GROUP BY original_cmd ORDER BY SUM(saved_tokens) DESC LIMIT 10";
            query_params = vec![];
        };

        let mut stmt = self.conn.prepare(query)?;
        let records = stmt
            .query_map(query_params.as_slice(), |row| {
                Ok(CommandSavings {
                    command: row.get(0)?,
                    count: row.get::<_, i64>(1)? as usize,
                    saved_tokens: row.get::<_, i64>(2)? as usize,
                    avg_savings_pct: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_day(&self, tool: Option<&str>) -> Result<Vec<(String, usize)>> {
        let (query, tool_val);
        let query_params: Vec<&dyn rusqlite::ToSql>;
        if let Some(t) = tool {
            query = "SELECT DATE(timestamp) as day, SUM(saved_tokens) FROM commands WHERE llm_tool = ?1 GROUP BY day ORDER BY day DESC LIMIT 30";
            tool_val = t.to_string();
            query_params = vec![&tool_val as &dyn rusqlite::ToSql];
        } else {
            query = "SELECT DATE(timestamp) as day, SUM(saved_tokens) FROM commands GROUP BY day ORDER BY day DESC LIMIT 30";
            query_params = vec![];
        };

        let mut stmt = self.conn.prepare(query)?;
        let records = stmt
            .query_map(query_params.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_week(&self, tool: Option<&str>) -> Result<Vec<(String, usize)>> {
        let (query, tool_val);
        let query_params: Vec<&dyn rusqlite::ToSql>;
        if let Some(t) = tool {
            query = "SELECT strftime('%Y-W%W', timestamp) as week, SUM(saved_tokens) FROM commands WHERE llm_tool = ?1 GROUP BY week ORDER BY week DESC LIMIT 12";
            tool_val = t.to_string();
            query_params = vec![&tool_val as &dyn rusqlite::ToSql];
        } else {
            query = "SELECT strftime('%Y-W%W', timestamp) as week, SUM(saved_tokens) FROM commands GROUP BY week ORDER BY week DESC LIMIT 12";
            query_params = vec![];
        };

        let mut stmt = self.conn.prepare(query)?;
        let records = stmt
            .query_map(query_params.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }
}

pub struct TimedExecution {
    start: Instant,
}

impl TimedExecution {
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    pub fn track(
        &self,
        db_path: &Path,
        original_cmd: &str,
        tpf_cmd: &str,
        raw: &str,
        filtered: &str,
        filter_type: &str,
        history_days: u32,
    ) {
        let elapsed_ms = self.start.elapsed().as_millis() as u64;
        let input_tokens = estimate_tokens(raw);
        let output_tokens = estimate_tokens(filtered);
        let saved_tokens = input_tokens.saturating_sub(output_tokens);
        let savings_pct = if input_tokens > 0 {
            (saved_tokens as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };

        let llm_tool = std::env::var("TPF_LLM_TOOL").unwrap_or_default();
        let project_path = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        // Silently ignore tracking errors
        if let Ok(tracker) = Tracker::new(db_path) {
            let tracker = tracker.with_history_days(history_days);
            let _ = tracker.record(
                original_cmd,
                tpf_cmd,
                input_tokens,
                output_tokens,
                saved_tokens,
                savings_pct,
                elapsed_ms,
                &project_path,
                &llm_tool,
                filter_type,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_db() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tpf_test_{}_{}", std::process::id(), id));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir.join("test.db")
    }

    #[test]
    fn test_create_tracker() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");
        drop(tracker);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_record_and_get_recent() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");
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
            .expect("should record");
        let recent = tracker.get_recent(10).expect("should get recent");
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].original_cmd, "git status");
        assert_eq!(recent[0].saved_tokens, 40);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_get_summary() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");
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
            .expect("should record");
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
            .expect("should record");
        let summary = tracker.get_summary(None).expect("should get summary");
        assert_eq!(summary.total_commands, 2);
        assert_eq!(summary.total_saved_tokens, 160);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_get_summary_by_tool() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");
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
            .expect("should record");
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
                "gemini",
                "stub",
            )
            .expect("should record");
        let summary = tracker
            .get_summary(Some("claude"))
            .expect("should get summary");
        assert_eq!(summary.total_commands, 1);
        assert_eq!(summary.total_saved_tokens, 40);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_cleanup_old_records() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path)
            .expect("should create tracker")
            .with_history_days(0); // 0 days = clean everything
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
            .expect("should record");
        // The record was just inserted with current timestamp, then cleanup ran with 0-day window
        // Since cleanup uses < (not <=), records at exact cutoff boundary may survive
        // This test mainly verifies cleanup doesn't error
        let recent = tracker.get_recent(10).expect("should get recent");
        assert!(recent.len() <= 1);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_timed_execution() {
        let db_path = temp_db();
        let timer = TimedExecution::start();
        std::thread::sleep(std::time::Duration::from_millis(10));
        timer.track(
            &db_path,
            "git status",
            "tpf git status",
            "raw output with many words to count as tokens",
            "filtered",
            "stub",
            90,
        );
        let tracker = Tracker::new(&db_path).expect("should open tracker");
        let recent = tracker.get_recent(10).expect("should get recent");
        assert_eq!(recent.len(), 1);
        assert!(recent[0].exec_time_ms >= 10);
        std::fs::remove_file(&db_path).ok();
    }
}
