//! First-class read path for token-aware file exploration.

use anyhow::{Context, Result};
use std::fs;

#[allow(clippy::too_many_arguments)]
pub fn run(
    file_path: String,
    offset: Option<usize>,
    limit: Option<usize>,
    mode: String,
    numbered: bool,
    route: Option<String>,
    tool: Option<String>,
    verbose: bool,
    raw_mode: bool,
) -> Result<()> {
    let timer = crate::tracking::TimedExecution::start();
    let config = crate::config::Config::load().unwrap_or_default();
    let recipe_book = crate::filter::recipes::RecipeBook::load();
    let raw = fs::read_to_string(&file_path)
        .with_context(|| format!("Failed to read file: {}", file_path))?;

    let start_line = offset.unwrap_or(1).max(1);
    let total_file_lines = raw.split_terminator('\n').count();
    // Reading an empty file from line 1 and requesting zero lines are valid.
    // An empty page ends pagination. Do not store it or credit a read baseline.
    if start_line > 1 && start_line > total_file_lines && limit != Some(0) {
        let unit = if total_file_lines == 1 {
            "line"
        } else {
            "lines"
        };
        eprintln!(
            "tpf read: EOF ({total_file_lines} {unit}): --offset {start_line} is past the end of {file_path}"
        );
        return Ok(());
    }
    let selected = select_lines(&raw, start_line, limit);
    let rendered = render_lines(&selected, start_line, numbered);
    let read_mode = resolve_read_mode(&file_path, &mode);
    let rendered_hash = crate::artifacts::content_hash(&rendered);
    let source_cmd = format!("read {}", file_path);
    let mut context = crate::filter::context::FilterContext::from_parts(
        &source_cmd,
        route.as_deref().or(Some("read")),
        Some("read"),
        0,
        false,
        false,
        tool,
    )
    .with_read_metadata(&file_path, start_line, limit, &read_mode, &rendered_hash);
    let read_key = build_read_key(&file_path, start_line, limit, &read_mode, numbered);
    let store = crate::artifacts::ArtifactStore::open();
    let previous_state =
        if let (Some(store), Some(session_id)) = (store.as_ref(), context.session_id.as_deref()) {
            store.latest_read(session_id, &read_key)
        } else {
            None
        };
    let parent_handle = previous_state.as_ref().map(|state| state.handle.clone());
    let current_artifact = if let Some(store) = store.as_ref() {
        match store.store_text(crate::artifacts::StoreRequest {
            kind: "read",
            source_cmd: &context.source_cmd,
            content: &rendered,
            original_bytes: None,
            filter_type: None,
            exit_code: Some(0),
            session_id: context.session_id.as_deref(),
            parent_handle: parent_handle.as_deref(),
            read_path: Some(&file_path),
            read_offset: Some(start_line),
            read_limit: limit,
            read_mode: Some(&read_mode),
            content_hash: Some(&rendered_hash),
            max_bytes: None,
        }) {
            Ok(meta) => {
                if let Some(session_id) = context.session_id.as_deref() {
                    let _ = store.update_read_state(
                        session_id,
                        &read_key,
                        &meta.handle,
                        &rendered_hash,
                    );
                }
                context =
                    context.with_artifact_metadata(meta.handle.clone(), parent_handle.clone());
                Some(meta)
            }
            Err(err) => {
                if verbose {
                    eprintln!("tpf read: failed to persist artifact: {:#}", err);
                }
                None
            }
        }
    } else {
        None
    };

    let (filtered, filter_type) = if raw_mode {
        (rendered.clone(), "passthrough:raw".to_string())
    } else {
        let (recipe_filtered, recipe_filter_type) =
            crate::filter::registry::filter_output(&context, &rendered, &recipe_book);
        if let (Some(store), Some(current_meta), Some(previous)) = (
            store.as_ref(),
            current_artifact.as_ref(),
            previous_state.as_ref(),
        ) {
            match build_reread_candidate(
                store,
                previous,
                &rendered,
                start_line,
                current_meta,
                &recipe_filtered,
                &recipe_filter_type,
            ) {
                Ok(Some(candidate)) => candidate,
                Ok(None) | Err(_) => maybe_attach_detail_hint(
                    &recipe_filtered,
                    &rendered,
                    &current_meta.handle,
                    &recipe_filter_type,
                ),
            }
        } else if let Some(current_meta) = current_artifact.as_ref() {
            maybe_attach_detail_hint(
                &recipe_filtered,
                &rendered,
                &current_meta.handle,
                &recipe_filter_type,
            )
        } else {
            (recipe_filtered, recipe_filter_type)
        }
    };

    if !filtered.is_empty() {
        print!("{}", filtered);
        if !filtered.ends_with('\n') {
            println!();
        }
    }

    let is_sliced = selected.len() < total_file_lines;
    let raw_file_tokens = crate::utils::estimate_tokens(&raw);
    let slice_tokens = crate::utils::estimate_tokens(&rendered);
    let output_tokens = crate::utils::estimate_tokens(&filtered);

    let tracker_opt = if config.tracking.enabled {
        let db_path = config.resolve_db_path();
        crate::tracking::Tracker::new(&db_path)
            .ok()
            .map(|t| t.with_history_days(config.tracking.history_days))
    } else {
        None
    };

    let has_recent_baseline = is_sliced
        && tracker_opt
            .as_ref()
            .is_some_and(|t| t.has_recent_read_baseline(&file_path, &context));
    let first_slice_of_file = is_sliced && !has_recent_baseline;
    let (input_tokens, effective_filter_type) = compute_read_accounting(
        raw_file_tokens,
        slice_tokens,
        output_tokens,
        is_sliced,
        first_slice_of_file,
        &filter_type,
    );
    let saved_tokens = input_tokens.saturating_sub(output_tokens);
    let savings_pct = if input_tokens > 0 {
        (saved_tokens as f64 / input_tokens as f64) * 100.0
    } else {
        0.0
    };

    if verbose {
        eprintln!(
            "tpf read: {} tokens in, {} tokens out, {} saved ({:.1}%)",
            input_tokens, output_tokens, saved_tokens, savings_pct
        );
    }

    if crate::capture::learn::is_active_with_config(&config) {
        crate::capture::learn::capture_with_verbosity(
            &context.source_cmd,
            &rendered,
            &filtered,
            &effective_filter_type,
            context.exit_code,
            verbose,
        );
    }

    if let Some(tracker) = tracker_opt {
        let tpf_cmd = build_tpf_cmd(
            &file_path, start_line, limit, &mode, numbered, raw_mode, &context,
        );
        let entry = crate::tracking::RecordInput {
            original_cmd: &context.source_cmd,
            tpf_cmd: &tpf_cmd,
            input_tokens,
            output_tokens,
            saved_tokens,
            savings_pct,
            exec_time_ms: timer.elapsed_ms(),
            filter_type: &effective_filter_type,
        };
        let _ = tracker.record_with_context(&entry, &context);
    }

    Ok(())
}

fn compute_read_accounting(
    raw_file_tokens: usize,
    slice_tokens: usize,
    output_tokens: usize,
    is_sliced: bool,
    first_slice_of_file: bool,
    filter_type: &str,
) -> (usize, String) {
    if first_slice_of_file {
        let input_tokens = raw_file_tokens.max(slice_tokens).max(output_tokens);
        let effective_filter_type = if filter_type == "passthrough" {
            "read:sliced".to_string()
        } else {
            format!("read:sliced+{}", filter_type)
        };
        (input_tokens, effective_filter_type)
    } else if is_sliced {
        let input_tokens = slice_tokens.max(output_tokens);
        let effective_filter_type = if filter_type == "passthrough" {
            "read:sliced-repeat".to_string()
        } else {
            filter_type.to_string()
        };
        (input_tokens, effective_filter_type)
    } else {
        let input_tokens = slice_tokens.max(output_tokens);
        (input_tokens, filter_type.to_string())
    }
}

fn build_reread_candidate(
    store: &crate::artifacts::ArtifactStore,
    previous: &crate::artifacts::SessionReadState,
    rendered: &str,
    start_line: usize,
    current_meta: &crate::artifacts::ArtifactMeta,
    recipe_filtered: &str,
    recipe_filter_type: &str,
) -> Result<Option<(String, String)>> {
    let previous_artifact = store.load(&previous.handle)?;
    let candidate = if previous_artifact.meta.content_hash == current_meta.content_hash {
        format!(
            "[same as previous read in this session: {}]\n{}",
            previous.handle,
            crate::artifacts::detail_hint(&current_meta.handle)
        )
    } else {
        let diff = build_read_diff(&previous_artifact.content, rendered, start_line);
        format!(
            "{}\n{}",
            diff,
            crate::artifacts::detail_hint(&current_meta.handle)
        )
    };

    let current_tokens = crate::utils::estimate_tokens(&candidate);
    let recipe_tokens = crate::utils::estimate_tokens(recipe_filtered);
    if current_tokens < recipe_tokens {
        let filter_type = if previous_artifact.meta.content_hash == current_meta.content_hash {
            "stateful:reference".to_string()
        } else {
            "stateful:diff".to_string()
        };
        Ok(Some((candidate, filter_type)))
    } else {
        Ok(Some(maybe_attach_detail_hint(
            recipe_filtered,
            rendered,
            &current_meta.handle,
            recipe_filter_type,
        )))
    }
}

fn maybe_attach_detail_hint(
    filtered: &str,
    rendered: &str,
    artifact_handle: &str,
    filter_type: &str,
) -> (String, String) {
    if filtered == rendered {
        return (filtered.to_string(), filter_type.to_string());
    }

    let with_hint = if filtered.trim().is_empty() {
        crate::artifacts::detail_hint(artifact_handle)
    } else {
        format!(
            "{}\n{}",
            filtered.trim_end_matches('\n'),
            crate::artifacts::detail_hint(artifact_handle)
        )
    };

    if crate::utils::estimate_tokens(&with_hint) <= crate::utils::estimate_tokens(rendered) {
        (with_hint, filter_type.to_string())
    } else {
        (filtered.to_string(), filter_type.to_string())
    }
}

fn select_lines(text: &str, start_line: usize, limit: Option<usize>) -> Vec<String> {
    let lines: Vec<&str> = text.split_terminator('\n').collect();
    let start_idx = start_line.saturating_sub(1);
    if start_idx >= lines.len() {
        return Vec::new();
    }

    let end_idx = match limit {
        Some(0) => start_idx,
        Some(count) => usize::min(start_idx.saturating_add(count), lines.len()),
        None => lines.len(),
    };

    lines[start_idx..end_idx]
        .iter()
        .map(|line| (*line).to_string())
        .collect()
}

fn render_lines(lines: &[String], start_line: usize, numbered: bool) -> String {
    if !numbered {
        return lines.join("\n");
    }

    lines
        .iter()
        .enumerate()
        .map(|(idx, line)| format!("{:>6} {}", start_line + idx, line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn resolve_read_mode(file_path: &str, requested_mode: &str) -> String {
    if !requested_mode.eq_ignore_ascii_case("auto") {
        return requested_mode.trim().to_ascii_lowercase();
    }

    let lower = file_path.to_ascii_lowercase();
    if matches_extension(
        &lower,
        &[
            ".rs", ".go", ".py", ".js", ".jsx", ".ts", ".tsx", ".java", ".c", ".cc", ".cpp", ".h",
            ".hpp", ".rb", ".php", ".swift", ".kt", ".m", ".mm", ".scala", ".sh", ".zsh", ".bash",
            ".sql", ".toml", ".yaml", ".yml", ".tf", ".vue",
        ],
    ) {
        return "code".to_string();
    }
    if matches_extension(&lower, &[".md", ".txt", ".rst", ".adoc"]) {
        return "doc".to_string();
    }
    if matches_extension(&lower, &[".json", ".json5"]) {
        return "json".to_string();
    }
    if matches_extension(&lower, &[".jsonl", ".log"]) {
        return "log".to_string();
    }
    "read".to_string()
}

fn matches_extension(path: &str, suffixes: &[&str]) -> bool {
    suffixes.iter().any(|suffix| path.ends_with(suffix))
}

fn build_tpf_cmd(
    file_path: &str,
    start_line: usize,
    limit: Option<usize>,
    mode: &str,
    numbered: bool,
    raw_mode: bool,
    context: &crate::filter::context::FilterContext,
) -> String {
    let mut parts = vec!["tpf read".to_string(), crate::utils::shell_quote(file_path)];
    if start_line != 1 {
        parts.push(format!("--offset {}", start_line));
    }
    if let Some(limit) = limit {
        parts.push(format!("--limit {}", limit));
    }
    if !mode.eq_ignore_ascii_case("auto") {
        parts.push(format!("--mode {}", crate::utils::shell_quote(mode)));
    }
    if numbered {
        parts.push("--numbered".to_string());
    }
    if raw_mode {
        parts.push("--raw".to_string());
    }
    if context.route != "read" {
        parts.push(format!(
            "--route {}",
            crate::utils::shell_quote(&context.route)
        ));
    }
    if !context.llm_tool.is_empty() {
        parts.push(format!(
            "--tool {}",
            crate::utils::shell_quote(&context.llm_tool)
        ));
    }
    parts.join(" ")
}

fn build_read_key(
    file_path: &str,
    start_line: usize,
    limit: Option<usize>,
    read_mode: &str,
    numbered: bool,
) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        file_path,
        start_line,
        limit
            .map(|value| value.to_string())
            .unwrap_or_else(|| "all".to_string()),
        read_mode,
        numbered
    )
}

fn build_read_diff(previous: &str, current: &str, start_line: usize) -> String {
    let previous_lines: Vec<&str> = previous.lines().collect();
    let current_lines: Vec<&str> = current.lines().collect();
    let prefix = previous_lines
        .iter()
        .zip(current_lines.iter())
        .take_while(|(left, right)| left == right)
        .count();

    let mut previous_suffix = previous_lines.len();
    let mut current_suffix = current_lines.len();
    while previous_suffix > prefix
        && current_suffix > prefix
        && previous_lines[previous_suffix - 1] == current_lines[current_suffix - 1]
    {
        previous_suffix -= 1;
        current_suffix -= 1;
    }

    let removed = &previous_lines[prefix..previous_suffix];
    let added = &current_lines[prefix..current_suffix];
    let mut lines = vec![format!("@@ line {} @@", start_line + prefix)];
    lines.extend(removed.iter().take(20).map(|line| format!("-{}", line)));
    lines.extend(added.iter().take(20).map(|line| format!("+{}", line)));

    if removed.len() > 20 || added.len() > 20 {
        lines.push(format!(
            "... ({} removed, {} added lines total)",
            removed.len(),
            added.len()
        ));
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_select_lines_does_not_create_extra_line_for_trailing_newline() {
        let lines = select_lines("alpha\nbeta\n", 2, Some(2));
        assert_eq!(lines, vec!["beta".to_string()]);
    }

    #[test]
    fn test_select_lines_preserves_explicit_blank_lines() {
        let lines = select_lines("alpha\n\nbeta\n", 2, Some(2));
        assert_eq!(lines, vec!["".to_string(), "beta".to_string()]);
    }

    #[test]
    fn test_render_lines_numbers_empty_content_lines() {
        let rendered = render_lines(&["".to_string()], 4, true);
        assert_eq!(rendered, "     4 ");
    }

    #[test]
    fn test_resolve_read_mode_auto() {
        assert_eq!(resolve_read_mode("/tmp/demo.md", "auto"), "doc");
        assert_eq!(resolve_read_mode("/tmp/demo.rs", "auto"), "code");
        assert_eq!(resolve_read_mode("/tmp/demo", "auto"), "read");
    }

    #[test]
    fn test_build_tpf_cmd_includes_internal_route_only_when_needed() {
        let context = crate::filter::context::FilterContext::from_parts(
            "read /tmp/demo.md",
            Some("mcp-read"),
            Some("read"),
            0,
            false,
            false,
            Some("claude".to_string()),
        );

        let cmd = build_tpf_cmd("/tmp/demo.md", 5, Some(10), "auto", true, false, &context);

        assert!(cmd.contains("tpf read"));
        assert!(cmd.contains("--offset 5"));
        assert!(cmd.contains("--limit 10"));
        assert!(cmd.contains("--numbered"));
        assert!(cmd.contains("--route 'mcp-read'"));
        assert!(cmd.contains("--tool 'claude'"));
    }

    #[test]
    fn test_build_read_key_includes_slice_and_mode() {
        assert_eq!(
            build_read_key("/tmp/demo.md", 10, Some(20), "doc", true),
            "/tmp/demo.md:10:20:doc:true"
        );
    }

    #[test]
    fn test_build_read_diff_focuses_on_changed_block() {
        let diff = build_read_diff("a\nb\nc", "a\nbeta\nc", 10);
        assert!(diff.contains("@@ line 11 @@"));
        assert!(diff.contains("-b"));
        assert!(diff.contains("+beta"));
    }

    #[test]
    fn test_compute_read_accounting_first_slice_credits_full_file() {
        let (input, ft) = compute_read_accounting(8000, 550, 550, true, true, "passthrough");
        assert_eq!(input, 8000);
        assert_eq!(ft, "read:sliced");
    }

    #[test]
    fn test_compute_read_accounting_first_slice_with_compression_tags_both() {
        let (input, ft) = compute_read_accounting(8000, 550, 120, true, true, "recipe:custom");
        assert_eq!(input, 8000);
        assert_eq!(ft, "read:sliced+recipe:custom");
    }

    #[test]
    fn test_compute_read_accounting_first_slice_preserves_raw_provenance() {
        let (input, ft) = compute_read_accounting(8000, 550, 550, true, true, "passthrough:raw");
        assert_eq!(input, 8000);
        assert_eq!(ft, "read:sliced+passthrough:raw");
    }

    #[test]
    fn test_compute_read_accounting_repeat_slice_caps_baseline() {
        let (input, ft) = compute_read_accounting(8000, 550, 550, true, false, "passthrough");
        assert_eq!(input, 550);
        assert_eq!(ft, "read:sliced-repeat");
    }

    #[test]
    fn test_compute_read_accounting_repeat_slice_preserves_stateful_reference() {
        let (input, ft) = compute_read_accounting(8000, 550, 15, true, false, "stateful:reference");
        assert_eq!(input, 550);
        assert_eq!(ft, "stateful:reference");
    }

    #[test]
    fn test_compute_read_accounting_full_file_numbered_saves_zero() {
        let (input, ft) = compute_read_accounting(500, 620, 620, false, false, "passthrough");
        assert_eq!(input, 620);
        assert_eq!(ft, "passthrough");
    }

    #[test]
    fn test_compute_read_accounting_tiny_first_slice_never_underflows() {
        let (input, ft) = compute_read_accounting(10, 18, 18, true, true, "passthrough");
        assert_eq!(input, 18);
        assert_eq!(ft, "read:sliced");
    }
}
