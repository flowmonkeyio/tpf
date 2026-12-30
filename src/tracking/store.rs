//! SQLite-backed command tracking and analytics queries.
//!
//! Records every command with token counts, savings, execution time, LLM tool/model,
//! project path, and pipeline pattern. Provides aggregation queries for the dashboard.
//! Volume-weighted savings: `SUM(saved) / SUM(input)`, not `AVG(pct)`.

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
    base_cmd TEXT NOT NULL DEFAULT '',
    normalized_cmd TEXT NOT NULL DEFAULT '',
    effective_cmd TEXT DEFAULT '',
    injected_profile TEXT DEFAULT '',
    tpf_cmd TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    saved_tokens INTEGER NOT NULL,
    savings_pct REAL NOT NULL,
    exec_time_ms INTEGER DEFAULT 0,
    exit_code INTEGER DEFAULT 0,
    route TEXT DEFAULT 'command',
    content_kind TEXT DEFAULT 'generic',
    session_id TEXT DEFAULT '',
    artifact_id TEXT DEFAULT '',
    parent_artifact_id TEXT DEFAULT '',
    read_path TEXT DEFAULT '',
    read_offset INTEGER,
    read_limit INTEGER,
    read_mode TEXT DEFAULT '',
    content_hash TEXT DEFAULT '',
    project_path TEXT DEFAULT '',
    llm_tool TEXT DEFAULT '',
    llm_model TEXT DEFAULT '',
    filter_type TEXT DEFAULT 'rust',
    pipeline_pattern TEXT DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_timestamp ON commands(timestamp);
CREATE INDEX IF NOT EXISTS idx_project ON commands(project_path);
CREATE INDEX IF NOT EXISTS idx_llm_tool ON commands(llm_tool);
CREATE INDEX IF NOT EXISTS idx_base_cmd ON commands(base_cmd);
CREATE INDEX IF NOT EXISTS idx_normalized_cmd ON commands(normalized_cmd);
CREATE INDEX IF NOT EXISTS idx_effective_cmd ON commands(effective_cmd);
CREATE INDEX IF NOT EXISTS idx_injected_profile ON commands(injected_profile);
CREATE INDEX IF NOT EXISTS idx_route ON commands(route);
CREATE INDEX IF NOT EXISTS idx_session_id ON commands(session_id);
CREATE INDEX IF NOT EXISTS idx_artifact_id ON commands(artifact_id);
CREATE INDEX IF NOT EXISTS idx_read_path ON commands(read_path);
CREATE INDEX IF NOT EXISTS idx_content_hash ON commands(content_hash);
CREATE INDEX IF NOT EXISTS idx_pipeline_pattern ON commands(pipeline_pattern);
"#;

/// Tools that have subcommands - base_cmd keeps first two words.
/// Everything else: base_cmd is just the first word.
const SUBCOMMAND_TOOLS: &[&str] = &[
    "git",
    "cargo",
    "docker",
    "kubectl",
    "npm",
    "yarn",
    "pnpm",
    "go",
    "pip",
    "terraform",
    "helm",
    "make",
    "cmake",
    "systemctl",
    "brew",
];

/// Extract the base command for aggregation.
///
/// `git log --oneline -5`  -> `git log`
/// `cargo test --release`  -> `cargo test`
/// `ls -la /some/path`     -> `ls`
/// `python script.py`      -> `python`
pub fn extract_base_cmd(cmd: &str) -> String {
    let mut words = cmd.split_whitespace();
    let first = match words.next() {
        Some(w) => w,
        None => return String::new(),
    };
    if SUBCOMMAND_TOOLS.contains(&first) {
        if let Some(sub) = words.next() {
            // Skip flags as subcommand (e.g. "git -C /path log" -> "git")
            if !sub.starts_with('-') {
                return format!("{} {}", first, sub);
            }
        }
    }
    first.to_string()
}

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
        self.build_where_with(&[])
    }

    /// Build WHERE clause with additional fixed conditions (e.g., "llm_tool != ''")
    fn build_where_with(&self, extra: &[&str]) -> (String, Vec<String>) {
        let mut clauses = Vec::new();
        let mut params = Vec::new();
        if let Some(ref t) = self.tool {
            params.push(t.clone());
            clauses.push(format!("llm_tool = ?{}", params.len()));
        }
        if let Some(ref p) = self.project {
            if p.starts_with('/') {
                // Absolute path - exact match
                params.push(p.clone());
                clauses.push(format!("project_path = ?{}", params.len()));
            } else {
                // Name/substring - LIKE match
                params.push(format!("%{}%", p));
                clauses.push(format!("project_path LIKE ?{}", params.len()));
            }
        }
        for condition in extra {
            clauses.push(condition.to_string());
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
}

#[derive(Debug)]
pub struct ToolSummary {
    pub tool: String,
    pub total_commands: usize,
    pub total_input_tokens: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct ProjectSummary {
    pub project: String,
    pub total_commands: usize,
    pub total_input_tokens: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct ModelSummary {
    pub model: String,
    pub total_commands: usize,
    pub total_input_tokens: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct CategorySummary {
    pub category: String,
    pub total_commands: usize,
    pub total_input_tokens: usize,
    pub total_saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct FilterTypeSummary {
    pub filter_type: String,
    pub total_commands: usize,
    pub total_input_tokens: usize,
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
    pub total_input_tokens: usize,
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
pub struct SavingsOpportunity {
    pub base_cmd: String,
    pub project: String,
    pub count: usize,
    pub avg_input_tokens: usize,
    pub avg_savings_pct: f64,
    pub total_wasted: usize,
    pub sample_commands: Vec<String>,
}

#[derive(Debug)]
pub struct WindowSummary {
    pub count: usize,
    pub input_tokens: usize,
    pub saved_tokens: usize,
    pub savings_pct: f64,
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
    pub total_input_tokens: usize,
    pub saved_tokens: usize,
    pub avg_savings_pct: f64,
}

#[derive(Debug)]
pub struct PatternGroup {
    pub pattern: String,
    pub count: usize,
    pub total_input_tokens: usize,
    pub saved_tokens: usize,
    pub avg_savings_pct: f64,
    pub commands: Vec<CommandSavings>,
}

#[derive(Debug)]
pub struct CommandRecord {
    pub timestamp: String,
    pub original_cmd: String,
    pub effective_cmd: String,
    pub injected_profile: String,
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

pub struct RecordInput<'a> {
    pub original_cmd: &'a str,
    pub tpf_cmd: &'a str,
    pub input_tokens: usize,
    pub output_tokens: usize,
    pub saved_tokens: usize,
    pub savings_pct: f64,
    pub exec_time_ms: u64,
    pub filter_type: &'a str,
}

impl Tracker {
    pub fn new(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            #[cfg(unix)]
            let parent_existed = parent.exists();
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create DB directory: {}", parent.display()))?;
            #[cfg(unix)]
            if !parent_existed {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let conn = Connection::open(db_path)
            .with_context(|| format!("Failed to open database: {}", db_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(db_path, std::fs::Permissions::from_mode(0o600));
        }

        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .context("Failed to set WAL mode")?;
        conn.execute_batch("PRAGMA busy_timeout = 5000;")
            .context("Failed to set busy_timeout")?;

        // Schema versioning: only run migrations that haven't been applied
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap_or(0);

        if version < 1 {
            conn.execute_batch(SCHEMA)
                .context("Failed to create schema")?;
            conn.pragma_update(None, "user_version", 1)?;
        }
        if version < 2 {
            // Migration v2: add llm_model column
            let _ = conn.execute_batch("ALTER TABLE commands ADD COLUMN llm_model TEXT DEFAULT ''");
            let _ = conn
                .execute_batch("CREATE INDEX IF NOT EXISTS idx_llm_model ON commands(llm_model)");
            conn.pragma_update(None, "user_version", 2)?;
        }
        if version < 3 {
            // Migration v3: add base_cmd column for proper aggregation
            let _ = conn
                .execute_batch("ALTER TABLE commands ADD COLUMN base_cmd TEXT NOT NULL DEFAULT ''");
            let _ =
                conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_base_cmd ON commands(base_cmd)");
            // Backfill existing rows
            let mut stmt =
                conn.prepare("SELECT id, original_cmd FROM commands WHERE base_cmd = ''")?;
            let rows: Vec<(i64, String)> = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .filter_map(|r| r.ok())
                .collect();
            for (id, cmd) in &rows {
                let base = extract_base_cmd(cmd);
                let _ = conn.execute(
                    "UPDATE commands SET base_cmd = ?1 WHERE id = ?2",
                    params![base, id],
                );
            }
            conn.pragma_update(None, "user_version", 3)?;
        }
        if version < 4 {
            // Migration v4: add pipeline_pattern column
            let _ = conn
                .execute_batch("ALTER TABLE commands ADD COLUMN pipeline_pattern TEXT DEFAULT ''");
            let _ = conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_pipeline_pattern ON commands(pipeline_pattern)",
            );
            // Backfill existing rows
            let mut stmt =
                conn.prepare("SELECT id, original_cmd FROM commands WHERE pipeline_pattern = ''")?;
            let rows: Vec<(i64, String)> = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .filter_map(|r| r.ok())
                .collect();
            for (id, cmd) in &rows {
                let pattern = crate::utils::extract_pipeline_pattern(cmd);
                let _ = conn.execute(
                    "UPDATE commands SET pipeline_pattern = ?1 WHERE id = ?2",
                    params![pattern, id],
                );
            }
            conn.pragma_update(None, "user_version", 4)?;
        }
        if version < 5 {
            // Migration v5: recompute pipeline_pattern with space-aware pipe detection
            // v4 incorrectly split regex | (e.g. rg "foo|bar") as shell pipes
            let mut stmt = conn.prepare("SELECT id, original_cmd FROM commands")?;
            let rows: Vec<(i64, String)> = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .filter_map(|r| r.ok())
                .collect();
            for (id, cmd) in &rows {
                let pattern = crate::utils::extract_pipeline_pattern(cmd);
                let _ = conn.execute(
                    "UPDATE commands SET pipeline_pattern = ?1 WHERE id = ?2",
                    params![pattern, id],
                );
            }
            conn.pragma_update(None, "user_version", 5)?;
        }
        if version < 6 {
            // Migration v6: normalize project_path to git root
            // Subdirectories like my-project/packages/api -> my-project
            let mut stmt = conn
                .prepare("SELECT DISTINCT project_path FROM commands WHERE project_path != ''")?;
            let paths: Vec<String> = stmt
                .query_map([], |row| row.get(0))?
                .filter_map(|r| r.ok())
                .collect();
            for path in &paths {
                if let Some(root) = crate::utils::resolve_git_root_for_path(path) {
                    if root != *path {
                        let _ = conn.execute(
                            "UPDATE commands SET project_path = ?1 WHERE project_path = ?2",
                            params![root, path],
                        );
                    }
                }
            }
            conn.pragma_update(None, "user_version", 6)?;
        }
        if version < 7 {
            let _ = conn.execute_batch(
                "ALTER TABLE commands ADD COLUMN normalized_cmd TEXT NOT NULL DEFAULT ''",
            );
            let _ =
                conn.execute_batch("ALTER TABLE commands ADD COLUMN exit_code INTEGER DEFAULT 0");
            let _ =
                conn.execute_batch("ALTER TABLE commands ADD COLUMN route TEXT DEFAULT 'command'");
            let _ = conn.execute_batch(
                "ALTER TABLE commands ADD COLUMN content_kind TEXT DEFAULT 'generic'",
            );
            let _ = conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_normalized_cmd ON commands(normalized_cmd)",
            );
            let _ = conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_route ON commands(route)");

            let mut stmt =
                conn.prepare("SELECT id, original_cmd FROM commands WHERE normalized_cmd = ''")?;
            let rows: Vec<(i64, String)> = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .filter_map(|r| r.ok())
                .collect();
            for (id, cmd) in &rows {
                let normalized = crate::filter::context::normalize_source_command(cmd);
                let _ = conn.execute(
                    "UPDATE commands SET normalized_cmd = ?1 WHERE id = ?2",
                    params![normalized, id],
                );
            }

            let _ = conn.execute(
                "UPDATE commands SET route = CASE WHEN original_cmd LIKE 'filter %' THEN 'stdin' ELSE 'command' END WHERE route = ''",
                [],
            );

            conn.pragma_update(None, "user_version", 7)?;
        }
        if version < 8 {
            let _ = conn.execute_batch("ALTER TABLE commands ADD COLUMN read_path TEXT DEFAULT ''");
            let _ = conn.execute_batch("ALTER TABLE commands ADD COLUMN read_offset INTEGER");
            let _ = conn.execute_batch("ALTER TABLE commands ADD COLUMN read_limit INTEGER");
            let _ = conn.execute_batch("ALTER TABLE commands ADD COLUMN read_mode TEXT DEFAULT ''");
            let _ =
                conn.execute_batch("ALTER TABLE commands ADD COLUMN content_hash TEXT DEFAULT ''");
            let _ = conn
                .execute_batch("CREATE INDEX IF NOT EXISTS idx_read_path ON commands(read_path)");
            let _ = conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_content_hash ON commands(content_hash)",
            );
            conn.pragma_update(None, "user_version", 8)?;
        }
        if version < 9 {
            let _ =
                conn.execute_batch("ALTER TABLE commands ADD COLUMN session_id TEXT DEFAULT ''");
            let _ =
                conn.execute_batch("ALTER TABLE commands ADD COLUMN artifact_id TEXT DEFAULT ''");
            let _ = conn.execute_batch(
                "ALTER TABLE commands ADD COLUMN parent_artifact_id TEXT DEFAULT ''",
            );
            let _ = conn
                .execute_batch("CREATE INDEX IF NOT EXISTS idx_session_id ON commands(session_id)");
            let _ = conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_artifact_id ON commands(artifact_id)",
            );
            conn.pragma_update(None, "user_version", 9)?;
        }
        if version < 10 {
            let _ =
                conn.execute_batch("ALTER TABLE commands ADD COLUMN effective_cmd TEXT DEFAULT ''");
            let _ = conn
                .execute_batch("ALTER TABLE commands ADD COLUMN injected_profile TEXT DEFAULT ''");
            let _ = conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_effective_cmd ON commands(effective_cmd)",
            );
            let _ = conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_injected_profile ON commands(injected_profile)",
            );
            conn.pragma_update(None, "user_version", 10)?;
        }

        Ok(Self {
            conn,
            history_days: 90,
        })
    }

    pub fn with_history_days(mut self, days: u32) -> Self {
        self.history_days = days;
        self
    }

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
        let mut context = crate::filter::context::FilterContext::from_parts(
            original_cmd,
            None,
            None,
            0,
            false,
            false,
            None,
        );
        context.project_path = project_path.to_string();
        context.llm_tool = llm_tool.to_string();
        context.llm_model = llm_model.to_string();

        let entry = RecordInput {
            original_cmd,
            tpf_cmd,
            input_tokens,
            output_tokens,
            saved_tokens,
            savings_pct,
            exec_time_ms,
            filter_type,
        };

        self.record_with_context(&entry, &context)
    }

    pub fn record_with_context(
        &self,
        entry: &RecordInput<'_>,
        context: &crate::filter::context::FilterContext,
    ) -> Result<()> {
        let timestamp = Utc::now().to_rfc3339();
        let base_cmd = extract_base_cmd(entry.original_cmd);
        let pipeline_pattern = crate::utils::extract_pipeline_pattern(entry.original_cmd);
        let normalized_cmd = if context.normalized_cmd.is_empty() {
            crate::filter::context::normalize_source_command(entry.original_cmd)
        } else {
            context.normalized_cmd.clone()
        };
        let effective_cmd = context.effective_cmd.as_deref().unwrap_or("");
        let injected_profile = context.injected_profile.as_deref().unwrap_or("");
        self.conn.execute(
            "INSERT INTO commands (timestamp, original_cmd, base_cmd, normalized_cmd, effective_cmd, injected_profile, tpf_cmd, input_tokens, output_tokens, saved_tokens, savings_pct, exec_time_ms, exit_code, route, content_kind, session_id, artifact_id, parent_artifact_id, read_path, read_offset, read_limit, read_mode, content_hash, project_path, llm_tool, llm_model, filter_type, pipeline_pattern)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)",
            params![
                timestamp,
                entry.original_cmd,
                base_cmd,
                normalized_cmd,
                effective_cmd,
                injected_profile,
                entry.tpf_cmd,
                entry.input_tokens as i64,
                entry.output_tokens as i64,
                entry.saved_tokens as i64,
                entry.savings_pct,
                entry.exec_time_ms as i64,
                context.exit_code,
                &context.route,
                &context.content_kind,
                context.session_id.as_deref().unwrap_or(""),
                context.artifact_id.as_deref().unwrap_or(""),
                context.parent_artifact_id.as_deref().unwrap_or(""),
                context.read_path.as_deref().unwrap_or(""),
                context.read_offset.map(|value| value as i64),
                context.read_limit.map(|value| value as i64),
                context.read_mode.as_deref().unwrap_or(""),
                context.content_hash.as_deref().unwrap_or(""),
                &context.project_path,
                &context.llm_tool,
                &context.llm_model,
                entry.filter_type,
                pipeline_pattern,
            ],
        ).context("Failed to insert command record")?;

        self.cleanup()?;
        Ok(())
    }

    /// Returns true if `file_path` (or its canonical target) already has a recorded
    /// `read` / `mcp-read` row in the active session (or within the last 6 hours
    /// for the same `llm_tool` when `session_id` is empty).
    pub fn has_recent_read_baseline(
        &self,
        file_path: &str,
        context: &crate::filter::context::FilterContext,
    ) -> bool {
        let raw_path = file_path;
        let canonical_target = std::fs::canonicalize(file_path).ok();
        let canonical_str = canonical_target
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| raw_path.to_string());

        let session_id = context.session_id.as_deref().filter(|s| !s.is_empty());
        let cutoff = (Utc::now() - chrono::Duration::hours(6)).to_rfc3339();

        let direct_hit: bool = if let Some(sid) = session_id {
            self.conn
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM commands
                        WHERE route IN ('read', 'mcp-read')
                          AND (read_path = ?1 OR read_path = ?2)
                          AND session_id = ?3
                    )",
                    params![raw_path, canonical_str, sid],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(0)
                != 0
        } else {
            self.conn
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM commands
                        WHERE route IN ('read', 'mcp-read')
                          AND (read_path = ?1 OR read_path = ?2)
                          AND llm_tool = ?3
                          AND timestamp >= ?4
                    )",
                    params![raw_path, canonical_str, &context.llm_tool, cutoff],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(0)
                != 0
        };

        if direct_hit {
            return true;
        }

        // Reverse-direction fallback: handles `./file.py` logged before `/abs/path/file.py`
        // or `/var/...` logged before `/private/var/...` on macOS.
        let Some(target) = canonical_target else {
            return false;
        };
        let distinct_sql = if session_id.is_some() {
            "SELECT DISTINCT read_path FROM commands
             WHERE route IN ('read', 'mcp-read')
               AND read_path != ''
               AND session_id = ?1"
        } else {
            "SELECT DISTINCT read_path FROM commands
             WHERE route IN ('read', 'mcp-read')
               AND read_path != ''
               AND llm_tool = ?1
               AND timestamp >= ?2"
        };

        let Ok(mut stmt) = self.conn.prepare(distinct_sql) else {
            return false;
        };
        fn map_read_path(row: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
            row.get::<_, String>(0)
        }
        let rows = if let Some(sid) = session_id {
            stmt.query_map(params![sid], map_read_path)
        } else {
            stmt.query_map(params![&context.llm_tool, cutoff], map_read_path)
        };

        if let Ok(iter) = rows {
            for path in iter.flatten() {
                if std::fs::canonicalize(&path).ok().as_ref() == Some(&target) {
                    return true;
                }
            }
        }

        false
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

    /// Lightweight aggregate for the status dashboard: (count, saved_tokens, input_tokens)
    pub fn aggregate_totals(&self) -> Result<(usize, usize, usize)> {
        let row = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(saved_tokens),0), COALESCE(SUM(input_tokens),0) FROM commands",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)? as usize,
                    row.get::<_, i64>(1)? as usize,
                    row.get::<_, i64>(2)? as usize,
                ))
            },
        )?;
        Ok(row)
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

        let top_commands = self.get_by_command(20, filter)?;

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
            "SELECT timestamp, original_cmd, effective_cmd, injected_profile, tpf_cmd, input_tokens, output_tokens, saved_tokens, savings_pct, exec_time_ms, llm_tool, llm_model, filter_type, project_path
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
                    effective_cmd: row.get(2)?,
                    injected_profile: row.get(3)?,
                    tpf_cmd: row.get(4)?,
                    input_tokens: row.get::<_, i64>(5)? as usize,
                    output_tokens: row.get::<_, i64>(6)? as usize,
                    saved_tokens: row.get::<_, i64>(7)? as usize,
                    savings_pct: row.get(8)?,
                    exec_time_ms: row.get::<_, i64>(9)? as u64,
                    llm_tool: row.get(10)?,
                    llm_model: row.get(11)?,
                    filter_type: row.get(12)?,
                    project_path: row.get(13)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_command(
        &self,
        limit: usize,
        filter: &QueryFilter,
    ) -> Result<Vec<CommandSavings>> {
        let (where_clause, param_vals) = filter.build_where();
        let mut sql_params = QueryFilter::to_sql_params(&param_vals);
        let limit_val = limit as i64;
        sql_params.push(&limit_val);

        let query = format!(
            "SELECT base_cmd, COUNT(*), SUM(input_tokens), SUM(saved_tokens), CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END \
             FROM commands{} \
             GROUP BY base_cmd ORDER BY SUM(input_tokens) DESC LIMIT ?{}",
            where_clause,
            sql_params.len()
        );

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(CommandSavings {
                    command: row.get(0)?,
                    count: row.get::<_, i64>(1)? as usize,
                    total_input_tokens: row.get::<_, i64>(2)? as usize,
                    saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_pipeline_pattern(&self, filter: &QueryFilter) -> Result<Vec<CommandSavings>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT pipeline_pattern, COUNT(*), SUM(input_tokens), SUM(saved_tokens), CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END \
             FROM commands{} \
             GROUP BY pipeline_pattern ORDER BY SUM(input_tokens) DESC LIMIT 20",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(CommandSavings {
                    command: row.get(0)?,
                    count: row.get::<_, i64>(1)? as usize,
                    total_input_tokens: row.get::<_, i64>(2)? as usize,
                    saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_patterns_grouped(
        &self,
        filter: &QueryFilter,
        max_patterns: usize,
        max_cmds_per: usize,
    ) -> Result<Vec<PatternGroup>> {
        let top_patterns = self.get_by_pipeline_pattern(filter)?;

        let mut groups = Vec::new();
        for ps in top_patterns.into_iter().take(max_patterns) {
            let commands = self.get_commands_for_pattern(&ps.command, filter, max_cmds_per)?;
            groups.push(PatternGroup {
                pattern: ps.command,
                count: ps.count,
                total_input_tokens: ps.total_input_tokens,
                saved_tokens: ps.saved_tokens,
                avg_savings_pct: ps.avg_savings_pct,
                commands,
            });
        }
        Ok(groups)
    }

    fn get_commands_for_pattern(
        &self,
        pattern: &str,
        filter: &QueryFilter,
        limit: usize,
    ) -> Result<Vec<CommandSavings>> {
        let (base_where, mut param_vals) = filter.build_where();
        param_vals.push(pattern.to_string());
        let pattern_idx = param_vals.len();

        let where_clause = if base_where.is_empty() {
            format!(" WHERE pipeline_pattern = ?{}", pattern_idx)
        } else {
            format!("{} AND pipeline_pattern = ?{}", base_where, pattern_idx)
        };

        let query = format!(
            "SELECT original_cmd, COUNT(*), SUM(input_tokens), SUM(saved_tokens), \
             CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END \
             FROM commands{} \
             GROUP BY original_cmd ORDER BY SUM(input_tokens) DESC LIMIT ?{}",
            where_clause,
            param_vals.len() + 1
        );

        let mut sql_params = QueryFilter::to_sql_params(&param_vals);
        let limit_val = limit as i64;
        sql_params.push(&limit_val);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(CommandSavings {
                    command: row.get(0)?,
                    count: row.get::<_, i64>(1)? as usize,
                    total_input_tokens: row.get::<_, i64>(2)? as usize,
                    saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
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
        let (where_clause, param_vals) = filter.build_where_with(&["llm_tool != ''"]);
        let query = format!(
            "SELECT llm_tool, COUNT(*), SUM(input_tokens), SUM(saved_tokens), CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END FROM commands{} GROUP BY llm_tool ORDER BY SUM(input_tokens) DESC",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(ToolSummary {
                    tool: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_input_tokens: row.get::<_, i64>(2)? as usize,
                    total_saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_model(&self, filter: &QueryFilter) -> Result<Vec<ModelSummary>> {
        let (where_clause, param_vals) = filter.build_where_with(&["llm_model != ''"]);
        let query = format!(
            "SELECT llm_model, COUNT(*), SUM(input_tokens), SUM(saved_tokens), CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END FROM commands{} GROUP BY llm_model ORDER BY SUM(input_tokens) DESC",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(ModelSummary {
                    model: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_input_tokens: row.get::<_, i64>(2)? as usize,
                    total_saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_project(&self, filter: &QueryFilter) -> Result<Vec<ProjectSummary>> {
        let (where_clause, param_vals) = filter.build_where_with(&["project_path != ''"]);
        let query = format!(
            "SELECT project_path, COUNT(*), SUM(input_tokens), SUM(saved_tokens), CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END FROM commands{} GROUP BY project_path ORDER BY SUM(input_tokens) DESC LIMIT 10",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(ProjectSummary {
                    project: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_input_tokens: row.get::<_, i64>(2)? as usize,
                    total_saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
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
                    WHEN route IN ('read', 'mcp-read') OR original_cmd LIKE 'read %' THEN 'read' \
                    ELSE 'other' \
                END as category, \
                COUNT(*), SUM(input_tokens), SUM(saved_tokens), CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END \
             FROM commands{} \
             GROUP BY category ORDER BY SUM(input_tokens) DESC",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(CategorySummary {
                    category: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_input_tokens: row.get::<_, i64>(2)? as usize,
                    total_saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    pub fn get_by_filter_type(&self, filter: &QueryFilter) -> Result<Vec<FilterTypeSummary>> {
        let (where_clause, param_vals) = filter.build_where();
        let query = format!(
            "SELECT filter_type, COUNT(*), SUM(input_tokens), SUM(saved_tokens), CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END FROM commands{} GROUP BY filter_type ORDER BY SUM(input_tokens) DESC",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(FilterTypeSummary {
                    filter_type: row.get(0)?,
                    total_commands: row.get::<_, i64>(1)? as usize,
                    total_input_tokens: row.get::<_, i64>(2)? as usize,
                    total_saved_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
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

    /// Get commands with low savings, ordered by total wasted tokens.
    /// Groups by (base_cmd, project_path) for project-scoped recipe targeting.
    pub fn get_low_savings(
        &self,
        min_runs: usize,
        max_savings_pct: f64,
        filter: &QueryFilter,
    ) -> Result<Vec<SavingsOpportunity>> {
        let (where_clause, param_vals) = filter.build_where();

        let query = format!(
            "SELECT base_cmd, project_path, \
             COUNT(*), \
             CAST(AVG(input_tokens) AS INTEGER), \
             CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END, \
             SUM(output_tokens), \
             GROUP_CONCAT(DISTINCT SUBSTR(original_cmd, 1, 100)) \
             FROM commands{} \
             GROUP BY base_cmd, project_path \
             HAVING COUNT(*) >= ?{} AND CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END <= ?{} \
             ORDER BY SUM(output_tokens) DESC \
             LIMIT 20",
            where_clause,
            param_vals.len() + 1,
            param_vals.len() + 2,
        );

        let mut sql_params = QueryFilter::to_sql_params(&param_vals);
        let min_runs_val = min_runs as i64;
        sql_params.push(&min_runs_val);
        sql_params.push(&max_savings_pct);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                let samples_raw: String = row.get::<_, String>(6).unwrap_or_default();
                let sample_commands: Vec<String> = samples_raw
                    .split(',')
                    .take(3)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();

                Ok(SavingsOpportunity {
                    base_cmd: row.get(0)?,
                    project: row.get(1)?,
                    count: row.get::<_, i64>(2)? as usize,
                    avg_input_tokens: row.get::<_, i64>(3)? as usize,
                    avg_savings_pct: row.get(4)?,
                    total_wasted: row.get::<_, i64>(5)? as usize,
                    sample_commands,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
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
        let (where_clause, param_vals) =
            filter.build_where_with(&["project_path != ''", "llm_tool != ''"]);
        let query = format!(
            "SELECT project_path, llm_tool, COUNT(*), SUM(input_tokens), SUM(saved_tokens), CASE WHEN SUM(input_tokens) > 0 THEN SUM(saved_tokens) * 100.0 / SUM(input_tokens) ELSE 0.0 END FROM commands{} GROUP BY project_path, llm_tool ORDER BY SUM(input_tokens) DESC LIMIT 20",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let mut stmt = self.conn.prepare(&query)?;
        let records = stmt
            .query_map(sql_params.as_slice(), |row| {
                Ok(ProjectToolEntry {
                    project: row.get(0)?,
                    tool: row.get(1)?,
                    total_commands: row.get::<_, i64>(2)? as usize,
                    total_input_tokens: row.get::<_, i64>(3)? as usize,
                    total_saved_tokens: row.get::<_, i64>(4)? as usize,
                    avg_savings_pct: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(records)
    }

    /// Summary for a specific time window: (count, input_tokens, saved_tokens, savings_pct)
    pub fn get_summary_since(&self, since: &str, filter: &QueryFilter) -> Result<WindowSummary> {
        let (base_where, mut param_vals) = filter.build_where();
        param_vals.push(since.to_string());
        let ts_idx = param_vals.len();

        let where_clause = if base_where.is_empty() {
            format!(" WHERE timestamp >= ?{}", ts_idx)
        } else {
            format!("{} AND timestamp >= ?{}", base_where, ts_idx)
        };

        let query = format!(
            "SELECT COUNT(*), COALESCE(SUM(input_tokens),0), COALESCE(SUM(saved_tokens),0) FROM commands{}",
            where_clause
        );
        let sql_params = QueryFilter::to_sql_params(&param_vals);

        let (count, input, saved) = self.conn.query_row(&query, sql_params.as_slice(), |row| {
            Ok((
                row.get::<_, i64>(0)? as usize,
                row.get::<_, i64>(1)? as usize,
                row.get::<_, i64>(2)? as usize,
            ))
        })?;

        let pct = if input > 0 {
            (saved as f64 / input as f64) * 100.0
        } else {
            0.0
        };
        Ok(WindowSummary {
            count,
            input_tokens: input,
            saved_tokens: saved,
            savings_pct: pct,
        })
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

    pub fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    pub fn track(
        &self,
        db_path: &Path,
        tpf_cmd: &str,
        raw: &str,
        filtered: &str,
        filter_type: &str,
        history_days: u32,
        context: &crate::filter::context::FilterContext,
    ) {
        self.track_with_tokens(
            db_path,
            tpf_cmd,
            estimate_tokens(raw),
            estimate_tokens(filtered),
            filter_type,
            history_days,
            context,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn track_with_tokens(
        &self,
        db_path: &Path,
        tpf_cmd: &str,
        input_tokens: usize,
        output_tokens: usize,
        filter_type: &str,
        history_days: u32,
        context: &crate::filter::context::FilterContext,
    ) {
        let elapsed_ms = self.elapsed_ms();
        let saved_tokens = input_tokens.saturating_sub(output_tokens);
        let savings_pct = if input_tokens > 0 {
            (saved_tokens as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };

        // Silently ignore tracking errors
        if let Ok(tracker) = Tracker::new(db_path) {
            let tracker = tracker.with_history_days(history_days);
            let entry = RecordInput {
                original_cmd: &context.source_cmd,
                tpf_cmd,
                input_tokens,
                output_tokens,
                saved_tokens,
                savings_pct,
                exec_time_ms: elapsed_ms,
                filter_type,
            };
            let _ = tracker.record_with_context(&entry, context);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_extract_base_cmd() {
        // Subcommand tools: keep first 2 words
        assert_eq!(extract_base_cmd("git status"), "git status");
        assert_eq!(extract_base_cmd("git log --oneline -5"), "git log");
        assert_eq!(extract_base_cmd("cargo test --release"), "cargo test");
        assert_eq!(extract_base_cmd("docker ps -a"), "docker ps");
        assert_eq!(extract_base_cmd("npm install lodash"), "npm install");

        // Bare tool name (no subcommand)
        assert_eq!(extract_base_cmd("git"), "git");
        assert_eq!(extract_base_cmd("cargo"), "cargo");

        // Non-subcommand tools: first word only
        assert_eq!(extract_base_cmd("ls -la /tmp"), "ls");
        assert_eq!(extract_base_cmd("python script.py"), "python");
        assert_eq!(extract_base_cmd("find . -name '*.rs'"), "find");

        // Flags as subcommand should be skipped
        assert_eq!(extract_base_cmd("git -C /path log"), "git");

        // Empty
        assert_eq!(extract_base_cmd(""), "");
    }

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
        assert!(recent[0].effective_cmd.is_empty());
        assert!(recent[0].injected_profile.is_empty());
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
        let context = crate::filter::context::FilterContext::from_parts(
            "git status",
            Some("command"),
            None,
            0,
            false,
            false,
            Some("codex".to_string()),
        );
        timer.track(
            &db_path,
            "tpf git status",
            "raw output with many words to count as tokens",
            "filtered",
            "stub",
            90,
            &context,
        );
        let tracker = Tracker::new(&db_path).expect("should open tracker");
        let recent = tracker
            .get_recent(10, &QueryFilter::new())
            .expect("should get recent");
        assert_eq!(recent.len(), 1);
        assert!(recent[0].exec_time_ms >= 10);
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_record_with_context_persists_phase_zero_metadata() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");
        let context = crate::filter::context::FilterContext::from_parts(
            "env RUST_LOG=debug cargo test -- --nocapture",
            Some("prompt-compress"),
            Some("test"),
            1,
            false,
            false,
            Some("codex".to_string()),
        );

        tracker
            .record_with_context(
                &RecordInput {
                    original_cmd: &context.source_cmd,
                    tpf_cmd: "tpf filter --source-cmd 'cargo test'",
                    input_tokens: 100,
                    output_tokens: 40,
                    saved_tokens: 60,
                    savings_pct: 60.0,
                    exec_time_ms: 15,
                    filter_type: "recipe:test-summary",
                },
                &context,
            )
            .expect("should record with context");

        let row = tracker
            .conn
            .query_row(
                "SELECT normalized_cmd, exit_code, route, content_kind FROM commands LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .expect("should query stored metadata");

        assert_eq!(row.0, "cargo test -- --nocapture");
        assert_eq!(row.1, 1);
        assert_eq!(row.2, "prompt-compress");
        assert_eq!(row.3, "test");
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_record_with_context_persists_read_metadata() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");
        let context = crate::filter::context::FilterContext::from_parts(
            "read /tmp/demo.md",
            Some("read"),
            Some("read"),
            0,
            false,
            false,
            Some("codex".to_string()),
        )
        .with_session_id("session-read")
        .with_read_metadata("/tmp/demo.md", 5, Some(20), "doc", "abc123")
        .with_artifact_metadata("art_current", Some("art_parent".to_string()));

        tracker
            .record_with_context(
                &RecordInput {
                    original_cmd: &context.source_cmd,
                    tpf_cmd: "tpf read /tmp/demo.md --offset 5 --limit 20",
                    input_tokens: 80,
                    output_tokens: 40,
                    saved_tokens: 40,
                    savings_pct: 50.0,
                    exec_time_ms: 12,
                    filter_type: "recipe:read-doc",
                },
                &context,
            )
            .expect("should record read metadata");

        let row = tracker
            .conn
            .query_row(
                "SELECT session_id, artifact_id, parent_artifact_id, read_path, read_offset, read_limit, read_mode, content_hash FROM commands LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                },
            )
            .expect("should query stored read metadata");

        assert_eq!(row.0, "session-read");
        assert_eq!(row.1, "art_current");
        assert_eq!(row.2, "art_parent");
        assert_eq!(row.3, "/tmp/demo.md");
        assert_eq!(row.4, 5);
        assert_eq!(row.5, 20);
        assert_eq!(row.6, "doc");
        assert_eq!(row.7, "abc123");
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_has_recent_read_baseline_and_read_category() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");
        let tmp = tempfile::tempdir().expect("tempdir");
        let target_file = tmp.path().join("sample.py");
        std::fs::write(&target_file, "print('hi')\n").expect("write file");
        let file_str = target_file.to_str().expect("utf8");

        let ctx = crate::filter::context::FilterContext::from_parts(
            &format!("read {}", file_str),
            Some("read"),
            Some("read"),
            0,
            false,
            false,
            Some("gemini".to_string()),
        )
        .with_read_metadata(file_str, 1, Some(5), "code", "hash1");

        assert!(!tracker.has_recent_read_baseline(file_str, &ctx));

        tracker
            .record_with_context(
                &RecordInput {
                    original_cmd: &ctx.source_cmd,
                    tpf_cmd: "tpf read sample.py --limit 5",
                    input_tokens: 500,
                    output_tokens: 50,
                    saved_tokens: 450,
                    savings_pct: 90.0,
                    exec_time_ms: 4,
                    filter_type: "read:sliced",
                },
                &ctx,
            )
            .expect("record read");

        let canonical = std::fs::canonicalize(&target_file)
            .expect("canonicalize")
            .to_string_lossy()
            .into_owned();
        assert!(tracker.has_recent_read_baseline(&canonical, &ctx));

        let cats = tracker
            .get_by_category(&QueryFilter::new())
            .expect("categories");
        assert_eq!(cats.len(), 1);
        assert_eq!(cats[0].category, "read");
        assert_eq!(cats[0].total_saved_tokens, 450);

        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_savings_pct_volume_weighted() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");

        // Small command: input=100, saved=10 -> 10% per-row
        tracker
            .record(
                "git status",
                "tpf git status",
                100,
                90,
                10,
                10.0,
                50,
                "/tmp",
                "",
                "",
                "stub",
            )
            .expect("should record");

        // Large command: input=10000, saved=9000 -> 90% per-row
        tracker
            .record(
                "git status",
                "tpf git status",
                10000,
                1000,
                9000,
                90.0,
                100,
                "/tmp",
                "",
                "",
                "stub",
            )
            .expect("should record");

        // Old AVG(savings_pct) would give (10+90)/2 = 50%. Wrong.
        // Volume-weighted: SUM(saved)/SUM(input) = 9010/10100 = 89.2%. Correct.
        let by_cmd = tracker
            .get_by_command(20, &QueryFilter::new())
            .expect("should get by command");
        assert_eq!(by_cmd.len(), 1);
        let pct = by_cmd[0].avg_savings_pct;
        assert!(
            (pct - 89.2).abs() < 1.0,
            "expected ~89.2% volume-weighted savings, got {:.1}%",
            pct
        );
        std::fs::remove_file(&db_path).ok();
    }

    #[test]
    fn test_busy_timeout_configured() {
        let db_path = temp_db();
        let tracker = Tracker::new(&db_path).expect("should create tracker");
        let timeout: i64 = tracker
            .conn
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .expect("should query busy_timeout");
        assert_eq!(timeout, 5000);
        drop(tracker);
        std::fs::remove_file(&db_path).ok();
    }
}
