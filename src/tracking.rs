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
    llm_model TEXT DEFAULT '',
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

#[derive(Debug, Clone, Default)]
pub struct QueryFilter {
    pub tool: Option<String>,
    pub project: Option<String>,
}

impl QueryFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_tool(mut self, tool: Option<String>) -> Self {
        self.tool = tool;
        self
    }

    pub fn with_project(mut self, project: Option<String>) -> Self {
        self.project = project;
        self
    }

    fn build_where(&self) -> (String, Vec<String>) {
        let mut clauses = Vec::new();
        let mut params = Vec::new();
        if let Some(ref t) = self.tool {
            params.push(t.clone());
            clauses.push(format!("llm_tool = ?{}", params.len()));
        }
        if let Some(ref p) = self.project {
            params.push(p.clone());
            clauses.push(format!("project_path = ?{}", params.len()));
        }
        let where_str = if clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", clauses.join(" AND "))
        };
        (where_str, params)
    }

    fn to_sql_params(params: &[String]) -> Vec<&dyn rusqlite::ToSql> {
        params.iter().map(|s| s as &dyn rusqlite::ToSql).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.tool.is_none() && self.project.is_none()
    }
}

#[derive(Debug)]
pub struct ToolSummary {
    pub tool: String,
    pub total_commands: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct ProjectSummary {
    pub project: String,
    pub total_commands: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct ModelSummary {
    pub model: String,
    pub total_commands: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct CategorySummary {
    pub category: String,
    pub total_commands: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct FilterTypeSummary {
    pub filter_type: String,
    pub total_commands: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct ExecTimeStats {
    pub total_ms: u64,
    pub avg_ms: f64,
    pub min_ms: u64,
    pub max_ms: u64,
    pub p95_ms: u64,
}

#[derive(Debug)]
pub struct ProjectToolEntry {
    pub project: String,
    pub tool: String,
    pub total_commands: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct CumulativeEntry {
    pub day: String,
    pub daily_saved: usize,
    pub cumulative_saved: usize,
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
    pub llm_model: String,
    pub filter_type: String,
    pub project_path: String,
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

        // Migration: add llm_model column if missing (for DBs created before this field existed)
        let _ = conn.execute_batch("ALTER TABLE commands ADD COLUMN llm_model TEXT DEFAULT ''");
        let _ =
            conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_llm_model ON commands(llm_model)");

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
        llm_model: &str,
        filter_type: &str,
    ) -> Result<()> {
        let timestamp = Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO commands (timestamp, original_cmd, tpf_cmd, input_tokens, output_tokens, saved_tokens, savings_pct, exec_time_ms, project_path, llm_tool, llm_model, filter_type)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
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
                llm_model,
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

    pub fn get_summary(&self, filter: &QueryFilter) -> Result<GainSummary> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT COUNT(*), COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), COALESCE(SUM(saved_tokens),0) FROM commands{}",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let (total_commands, total_input, total_output, total_saved) =
            self.conn.query_row(&query, sql_params.as_slice(), |row| {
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

        let top_commands = self.get_by_command(filter)?;

        Ok(GainSummary {
            total_commands,
            total_input_tokens: total_input,
            total_output_tokens: total_output,
            total_saved_tokens: total_saved,
            overall_savings_pct: overall_pct,
            top_commands,
        })
    }

    pub fn get_recent(&self, limit: usize, filter: &QueryFilter) -> Result<Vec<CommandRecord>> {
        let (where_clause, param_vals) = filter.build_where();
        let mut sql_params = QueryFilter::to_sql_params(&param_vals);
        let limit_val = limit as i64;
        sql_params.push(&limit_val);

        let query = format!(
            "SELECT timestamp, original_cmd, tpf_cmd, input_tokens, output_tokens, saved_tokens, savings_pct, exec_time_ms, llm_tool, llm_model, filter_type, project_path
             FROM commands{} ORDER BY timestamp DESC LIMIT ?{}",
            where_clause,
            sql_params.len()
        );

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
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
                    llm_model: row.get(9)?,
                    filter_type: row.get(10)?,
                    project_path: row.get(11)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_command(&self, filter: &QueryFilter) -> Result<Vec<CommandSavings>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT original_cmd, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands{} GROUP BY original_cmd ORDER BY SUM(saved_tokens) DESC LIMIT 10",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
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

    pub fn get_by_day(&self, filter: &QueryFilter) -> Result<Vec<(String, usize)>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT DATE(timestamp) as day, SUM(saved_tokens) FROM commands{} GROUP BY day ORDER BY day DESC LIMIT 30",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_week(&self, filter: &QueryFilter) -> Result<Vec<(String, usize)>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT strftime('%Y-W%W', timestamp) as week, SUM(saved_tokens) FROM commands{} GROUP BY week ORDER BY week DESC LIMIT 12",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_tool(&self, filter: &QueryFilter) -> Result<Vec<ToolSummary>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT llm_tool, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands{} WHERE llm_tool != '' GROUP BY llm_tool ORDER BY SUM(saved_tokens) DESC",
            if where_clause.is_empty() { "" } else { &where_clause }
        );
        // Fix: if there's already a WHERE, need AND instead of WHERE
        let query = if !where_clause.is_empty() {
            format!(
                "SELECT llm_tool, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands{} AND llm_tool != '' GROUP BY llm_tool ORDER BY SUM(saved_tokens) DESC",
                where_clause
            )
        } else {
            query
        };
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(ToolSummary {
                    tool: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_saved_tokens: row.get::<_, i64>(2)? as usize,
                    avg_savings_pct: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_model(&self, filter: &QueryFilter) -> Result<Vec<ModelSummary>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = if !where_clause.is_empty() {
            format!(
                "SELECT llm_model, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands{} AND llm_model != '' GROUP BY llm_model ORDER BY SUM(saved_tokens) DESC",
                where_clause
            )
        } else {
            "SELECT llm_model, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands WHERE llm_model != '' GROUP BY llm_model ORDER BY SUM(saved_tokens) DESC".to_string()
        };
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(ModelSummary {
                    model: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_saved_tokens: row.get::<_, i64>(2)? as usize,
                    avg_savings_pct: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_project(&self, filter: &QueryFilter) -> Result<Vec<ProjectSummary>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = if !where_clause.is_empty() {
            format!(
                "SELECT project_path, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands{} AND project_path != '' GROUP BY project_path ORDER BY SUM(saved_tokens) DESC LIMIT 10",
                where_clause
            )
        } else {
            "SELECT project_path, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands WHERE project_path != '' GROUP BY project_path ORDER BY SUM(saved_tokens) DESC LIMIT 10".to_string()
        };
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(ProjectSummary {
                    project: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_saved_tokens: row.get::<_, i64>(2)? as usize,
                    avg_savings_pct: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_category(&self, filter: &QueryFilter) -> Result<Vec<CategorySummary>> {
        // Derive category from the first word of original_cmd
        // Use CASE to map commands to categories matching registry.rs
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT \
                CASE \
                    WHEN original_cmd LIKE 'git %' THEN 'git' \
                    WHEN original_cmd LIKE 'cargo %' THEN 'cargo' \
                    WHEN original_cmd LIKE 'ls%' OR original_cmd LIKE 'eza%' OR original_cmd LIKE 'exa%' THEN 'ls' \
                    WHEN original_cmd LIKE 'find %' THEN 'find' \
                    WHEN original_cmd LIKE 'tree%' THEN 'tree' \
                    ELSE 'other' \
                END as category, \
                COUNT(*), SUM(saved_tokens), AVG(savings_pct) \
             FROM commands{} \
             GROUP BY category ORDER BY SUM(saved_tokens) DESC",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(CategorySummary {
                    category: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_saved_tokens: row.get::<_, i64>(2)? as usize,
                    avg_savings_pct: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_filter_type(&self, filter: &QueryFilter) -> Result<Vec<FilterTypeSummary>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT filter_type, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands{} GROUP BY filter_type ORDER BY SUM(saved_tokens) DESC",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(FilterTypeSummary {
                    filter_type: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_saved_tokens: row.get::<_, i64>(2)? as usize,
                    avg_savings_pct: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_exec_time_stats(&self, filter: &QueryFilter) -> Result<ExecTimeStats> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT COALESCE(SUM(exec_time_ms),0), COALESCE(AVG(exec_time_ms),0), COALESCE(MIN(exec_time_ms),0), COALESCE(MAX(exec_time_ms),0) FROM commands{}",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let (total, avg, min, max) = self.conn.query_row(&query, sql_params.as_slice(), |row| {
            Ok((
                row.get::<_, i64>(0)? as u64,
                row.get::<_, f64>(1)?,
                row.get::<_, i64>(2)? as u64,
                row.get::<_, i64>(3)? as u64,
            ))
        })?;

        // p95: get the exec_time_ms at the 95th percentile position
        let count_query = format!("SELECT COUNT(*) FROM commands{}", where_clause);
        let count: i64 = self
            .conn
            .query_row(&count_query, sql_params.as_slice(), |row| row.get(0))?;

        let p95 = if count > 0 {
            let offset = ((count as f64) * 0.95).ceil() as i64 - 1;
            let offset = offset.max(0);
            let p95_query = format!(
                "SELECT exec_time_ms FROM commands{} ORDER BY exec_time_ms ASC LIMIT 1 OFFSET ?{}",
                where_clause,
                param_vals.len() + 1
            );
            let mut p95_params = QueryFilter::to_sql_params(&param_vals);
            p95_params.push(&offset);
            self.conn
                .query_row(&p95_query, p95_params.as_slice(), |row| {
                    Ok(row.get::<_, i64>(0)? as u64)
                })
                .unwrap_or(max)
        } else {
            0
        };

        Ok(ExecTimeStats {
            total_ms: total,
            avg_ms: avg,
            min_ms: min,
            max_ms: max,
            p95_ms: p95,
        })
    }

    pub fn get_by_month(&self, filter: &QueryFilter) -> Result<Vec<(String, usize)>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT strftime('%Y-%m', timestamp) as month, SUM(saved_tokens) FROM commands{} GROUP BY month ORDER BY month DESC LIMIT 12",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_project_tool_matrix(&self, filter: &QueryFilter) -> Result<Vec<ProjectToolEntry>> {
        let (where_clause, param_vals) = filter.build_where();
        let extra = if where_clause.is_empty() {
            " WHERE project_path != '' AND llm_tool != ''"
        } else {
            " AND project_path != '' AND llm_tool != ''"
        };
        let query = format!(
            "SELECT project_path, llm_tool, COUNT(*), SUM(saved_tokens), AVG(savings_pct) FROM commands{}{} GROUP BY project_path, llm_tool ORDER BY SUM(saved_tokens) DESC LIMIT 20",
            where_clause, extra
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(ProjectToolEntry {
                    project: row.get(0)?,
                    tool: row.get(1)?,
                    total_commands: row.get::<_, i64>(2)? as usize,
                    total_saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_cumulative(&self, filter: &QueryFilter) -> Result<Vec<CumulativeEntry>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT DATE(timestamp) as day, SUM(saved_tokens) as daily_saved FROM commands{} GROUP BY day ORDER BY day ASC LIMIT 90",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let daily: Vec<(String, usize)> = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut cumulative = 0usize;
        let entries = daily
            .into_iter()
            .map(|(day, daily_saved)| {
                cumulative += daily_saved;
                CumulativeEntry {
                    day,
                    daily_saved,
                    cumulative_saved: cumulative,
                }
            })
            .collect();

        Ok(entries)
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
        let llm_model = std::env::var("TPF_LLM_MODEL").unwrap_or_default();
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
                &llm_model,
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
                "/tmp/project-a",
                "",
                "",
                "stub",
            )
            .expect("should record");
        let recent = tracker
            .get_recent(10, &QueryFilter::new())
            .expect("should get recent");
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].original_cmd, "git status");
        assert_eq!(recent[0].saved_tokens, 40);
        assert_eq!(recent[0].project_path, "/tmp/project-a");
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
                "",
                "stub",
            )
            .expect("should record");
        let summary = tracker
            .get_summary(&QueryFilter::new())
            .expect("should get summary");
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
                "gemini",
                "",
                "stub",
            )
            .expect("should record");
        let filter = QueryFilter::new().with_tool(Some("claude".to_string()));
        let summary = tracker.get_summary(&filter).expect("should get summary");
        assert_eq!(summary.total_commands, 1);
        assert_eq!(summary.total_saved_tokens, 40);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_get_summary_by_project() {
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
                "/proj/a",
                "claude",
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
                "/proj/b",
                "claude",
                "",
                "stub",
            )
            .expect("should record");
        let filter = QueryFilter::new().with_project(Some("/proj/a".to_string()));
        let summary = tracker.get_summary(&filter).expect("should get summary");
        assert_eq!(summary.total_commands, 1);
        assert_eq!(summary.total_saved_tokens, 40);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_get_summary_by_tool_and_project() {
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
                "/proj/a",
                "claude",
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
                "/proj/a",
                "gemini",
                "",
                "stub",
            )
            .expect("should record");
        tracker
            .record(
                "git diff",
                "tpf git diff",
                150,
                50,
                100,
                66.7,
                30,
                "/proj/b",
                "claude",
                "",
                "stub",
            )
            .expect("should record");
        let filter = QueryFilter::new()
            .with_tool(Some("claude".to_string()))
            .with_project(Some("/proj/a".to_string()));
        let summary = tracker.get_summary(&filter).expect("should get summary");
        assert_eq!(summary.total_commands, 1);
        assert_eq!(summary.total_saved_tokens, 40);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_get_by_tool() {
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
                "gemini",
                "",
                "stub",
            )
            .expect("should record");
        tracker
            .record(
                "git diff",
                "tpf git diff",
                150,
                50,
                100,
                66.7,
                30,
                "/tmp",
                "claude",
                "",
                "stub",
            )
            .expect("should record");
        let tools = tracker
            .get_by_tool(&QueryFilter::new())
            .expect("should get by tool");
        assert_eq!(tools.len(), 2);
        // claude has more saved tokens (40+100=140) than gemini (120)
        assert_eq!(tools[0].tool, "claude");
        assert_eq!(tools[0].total_commands, 2);
        assert_eq!(tools[0].total_saved_tokens, 140);
        assert_eq!(tools[1].tool, "gemini");
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_get_by_project() {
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
                "/proj/a",
                "claude",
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
                "/proj/b",
                "gemini",
                "",
                "stub",
            )
            .expect("should record");
        let projects = tracker
            .get_by_project(&QueryFilter::new())
            .expect("should get by project");
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0].project, "/proj/b"); // more saved tokens
        assert_eq!(projects[0].total_saved_tokens, 120);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_cleanup_old_records() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path)
            .expect("should create tracker")
            .with_history_days(0);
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
                "",
                "stub",
            )
            .expect("should record");
        let recent = tracker
            .get_recent(10, &QueryFilter::new())
            .expect("should get recent");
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
        let recent = tracker
            .get_recent(10, &QueryFilter::new())
            .expect("should get recent");
        assert_eq!(recent.len(), 1);
        assert!(recent[0].exec_time_ms >= 10);
        std::fs::remove_file(&db_path).ok();
    }
}
