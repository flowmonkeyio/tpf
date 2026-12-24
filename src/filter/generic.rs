//! Generic fallback filters used when no recipe or stub matches.

use lazy_static::lazy_static;
use regex::Regex;
use serde::de::IgnoredAny;

use super::context::FilterContext;
use crate::utils::{estimate_tokens, strip_ansi};

lazy_static! {
    static ref ERROR_LINE_RE: Regex = Regex::new(
        r"(?i)\b(error|warning|warn|fatal|panic|traceback|exception|assert(?:ion)?|caused by)\b"
    )
    .expect("valid generic error regex");
    static ref TEST_FAILURE_RE: Regex = Regex::new(
        r"(?i)(^--- FAIL:|^FAIL\b|^FAILED\b|^ERROR\b|^not ok\b|\bfail(?:ed|ures?)?\b|\bpanic\b|\bassert(?:ion)?\b|\btraceback\b)"
    )
    .expect("valid generic test failure regex");
    static ref TEST_SUMMARY_RE: Regex = Regex::new(
        r"(?i)(running \d+ tests?|test result:|short test summary info|failures:|tests?:|ran \d+ tests?|collected \d+ items|^ok\b|^PASS\b|^FAIL\b|^\d+\s+passed\b|^\d+\s+failed\b)"
    )
    .expect("valid generic test summary regex");
}

const MODERATE_TIER_TOKENS: usize = 500;
const AGGRESSIVE_TIER_TOKENS: usize = 2_000;
const SUMMARY_MAX_LINES: usize = 30;
const FOCUSED_MAX_LINES: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompressionTier {
    Light,
    Moderate,
    Aggressive,
}

/// Returns `true` when `text` (after ANSI stripping) is either:
/// - a single valid JSON object (`{...}`) or array (`[...]`), or
/// - NDJSON with at least 2 non-empty lines where every non-empty line is a
///   valid JSON object or array.
///
/// Uses `serde::de::IgnoredAny` so validation allocates no DOM tree.
pub fn is_json_payload(text: &str) -> bool {
    let cleaned = strip_ansi(text);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return false;
    }

    let is_delimited = (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'));
    if is_delimited && serde_json::from_str::<IgnoredAny>(trimmed).is_ok() {
        return true;
    }

    let mut non_empty_count = 0usize;
    for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let delimited = (line.starts_with('{') && line.ends_with('}'))
            || (line.starts_with('[') && line.ends_with(']'));
        if !delimited || serde_json::from_str::<IgnoredAny>(line).is_err() {
            return false;
        }
        non_empty_count += 1;
    }

    non_empty_count >= 2
}

pub fn filter_output(context: &FilterContext, output: &str) -> Option<(String, String)> {
    let baseline = strip_ansi(output);
    if baseline.is_empty() || context.content_kind == "read" || is_json_payload(&baseline) {
        return None;
    }

    let light_candidate = normalize_text(&baseline, context, false);
    let tier = compression_tier(&baseline);
    let focused_candidate = focused_candidate(context, &baseline, tier)
        .map(|text| normalize_text(&text, context, false))
        .filter(|text| !text.trim().is_empty());

    if let Some(candidate) = focused_candidate {
        if is_smaller(&candidate, &baseline) {
            let filter_type = if context.content_kind == "test" {
                "generic:test"
            } else if context.exit_code != 0 || contains_error_signal(&baseline) {
                "generic:error"
            } else {
                "generic:summary"
            };
            return Some((candidate, filter_type.to_string()));
        }
    }

    if is_smaller(&light_candidate, &baseline) {
        return Some((light_candidate, "generic:light".to_string()));
    }

    None
}

pub fn filter_piped_output(context: &FilterContext, output: &str) -> (String, String) {
    let baseline = strip_ansi(output);
    if baseline.is_empty() || context.content_kind == "read" {
        return (baseline, "piped".to_string());
    }
    if is_json_payload(&baseline) {
        return (baseline, "piped:json".to_string());
    }

    let candidate = normalize_text(&baseline, context, true);
    if is_smaller(&candidate, &baseline) {
        (candidate, "piped:generic".to_string())
    } else {
        (baseline, "piped".to_string())
    }
}

fn focused_candidate(
    context: &FilterContext,
    baseline: &str,
    tier: CompressionTier,
) -> Option<String> {
    match context.content_kind.as_str() {
        "test" => {
            if context.exit_code == 0 {
                extract_test_summary(baseline)
            } else {
                extract_test_failures(baseline).or_else(|| extract_test_summary(baseline))
            }
        }
        "log" => {
            if context.exit_code != 0 || contains_error_signal(baseline) {
                extract_error_lines(baseline)
            } else if tier != CompressionTier::Light {
                Some(summarize_lines(baseline, SUMMARY_MAX_LINES))
            } else {
                None
            }
        }
        "structured" => {
            if tier != CompressionTier::Light {
                Some(summarize_lines(baseline, SUMMARY_MAX_LINES))
            } else {
                None
            }
        }
        _ => {
            if context.exit_code != 0 || contains_error_signal(baseline) {
                extract_error_lines(baseline)
            } else if tier != CompressionTier::Light {
                Some(summarize_lines(baseline, SUMMARY_MAX_LINES))
            } else {
                None
            }
        }
    }
}

fn extract_test_summary(text: &str) -> Option<String> {
    collect_relevant_lines(text, &TEST_SUMMARY_RE, Some(&TEST_FAILURE_RE), 0, 0)
}

fn extract_test_failures(text: &str) -> Option<String> {
    collect_relevant_lines(text, &TEST_FAILURE_RE, Some(&TEST_SUMMARY_RE), 1, 1)
}

fn extract_error_lines(text: &str) -> Option<String> {
    collect_relevant_lines(text, &ERROR_LINE_RE, None, 0, 1)
}

fn collect_relevant_lines(
    text: &str,
    primary: &Regex,
    secondary: Option<&Regex>,
    before_radius: usize,
    after_radius: usize,
) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return None;
    }

    let mut selected = vec![false; lines.len()];
    for (idx, line) in lines.iter().enumerate() {
        let matched =
            primary.is_match(line) || secondary.map(|regex| regex.is_match(line)).unwrap_or(false);
        if !matched {
            continue;
        }

        let start = idx.saturating_sub(before_radius);
        let end = usize::min(idx + after_radius, lines.len() - 1);
        for slot in selected.iter_mut().take(end + 1).skip(start) {
            *slot = true;
        }
    }

    if !selected.iter().any(|flag| *flag) {
        return None;
    }

    if let Some(last_idx) = lines.iter().rposition(|line| !line.trim().is_empty()) {
        selected[last_idx] = true;
    }

    let relevant = selected
        .iter()
        .zip(lines.iter())
        .filter_map(|(keep, line)| keep.then_some(*line))
        .collect::<Vec<_>>()
        .join("\n");

    Some(summarize_lines(&relevant, FOCUSED_MAX_LINES))
}

fn summarize_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if total <= max_lines {
        return text.to_string();
    }

    let head_count = usize::min(10, max_lines.saturating_sub(1) / 3 + 1);
    let tail_count = usize::min(10, max_lines.saturating_sub(head_count + 1) / 2);
    let sample_count = max_lines.saturating_sub(head_count + tail_count + 1);

    let mut kept: Vec<String> = lines[..head_count]
        .iter()
        .map(|line| (*line).to_string())
        .collect();

    let middle_start = head_count;
    let middle_end = total.saturating_sub(tail_count);
    let middle_len = middle_end.saturating_sub(middle_start);
    if sample_count > 0 && middle_len > 0 {
        for i in 0..sample_count {
            let offset = ((i + 1) * middle_len) / (sample_count + 1);
            let idx = usize::min(middle_start + offset, middle_end.saturating_sub(1));
            kept.push(lines[idx].to_string());
        }
    }

    if tail_count > 0 {
        kept.extend(
            lines[total - tail_count..]
                .iter()
                .map(|line| (*line).to_string()),
        );
    }

    kept.push(format!(
        "... ({} total lines, showing first {}, sampled {}, last {})",
        total, head_count, sample_count, tail_count
    ));
    kept.join("\n")
}

fn normalize_text(text: &str, context: &FilterContext, pipe_safe: bool) -> String {
    let compacted = compact_paths(text, context);
    if pipe_safe {
        return compacted;
    }

    let deduped = dedup_consecutive_lines(&compacted);
    collapse_blank_lines(&deduped)
}

fn compact_paths(text: &str, context: &FilterContext) -> String {
    let project_prefix = if context.project_path.is_empty() {
        None
    } else {
        let mut value = context.project_path.clone();
        if !value.ends_with('/') {
            value.push('/');
        }
        Some(value)
    };

    let mut home_prefixes: Vec<String> = Vec::with_capacity(2);
    for candidate in [crate::config::tpf_home_dir(), dirs::home_dir()]
        .into_iter()
        .flatten()
    {
        let mut value = candidate.to_string_lossy().into_owned();
        if !value.is_empty() && value != "/" {
            if !value.ends_with('/') {
                value.push('/');
            }
            if !home_prefixes.contains(&value) {
                home_prefixes.push(value);
            }
        }
    }
    home_prefixes.sort_by_key(|a| std::cmp::Reverse(a.len()));

    text.lines()
        .map(|line| {
            let mut compacted = line.to_string();
            if let Some(prefix) = project_prefix.as_ref() {
                compacted = compacted.replace(prefix, "");
            }
            for prefix in &home_prefixes {
                compacted = compacted.replace(prefix, "~/");
            }
            compacted
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn dedup_consecutive_lines(text: &str) -> String {
    let mut result = Vec::new();
    let mut previous: Option<&str> = None;
    let mut count = 0usize;

    for line in text.lines() {
        match previous {
            Some(prev) if prev == line => {
                count += 1;
            }
            Some(prev) => {
                push_deduped_line(&mut result, prev, count);
                previous = Some(line);
                count = 1;
            }
            None => {
                previous = Some(line);
                count = 1;
            }
        }
    }

    if let Some(prev) = previous {
        push_deduped_line(&mut result, prev, count);
    }

    result.join("\n")
}

fn push_deduped_line(result: &mut Vec<String>, line: &str, count: usize) {
    if count > 1 && !line.trim().is_empty() {
        result.push(format!("{} (x{})", line, count));
    } else {
        result.push(line.to_string());
    }
}

fn collapse_blank_lines(text: &str) -> String {
    let mut result = Vec::new();
    let mut previous_blank = false;

    for line in text.lines() {
        if line.trim().is_empty() {
            if !previous_blank {
                result.push(line.to_string());
            }
            previous_blank = true;
        } else {
            result.push(line.to_string());
            previous_blank = false;
        }
    }

    result.join("\n")
}

fn contains_error_signal(text: &str) -> bool {
    text.lines().any(|line| ERROR_LINE_RE.is_match(line))
}

fn compression_tier(text: &str) -> CompressionTier {
    let tokens = estimate_tokens(text);
    if tokens < MODERATE_TIER_TOKENS {
        CompressionTier::Light
    } else if tokens < AGGRESSIVE_TIER_TOKENS {
        CompressionTier::Moderate
    } else {
        CompressionTier::Aggressive
    }
}

fn is_smaller(candidate: &str, baseline: &str) -> bool {
    let candidate_tokens = estimate_tokens(candidate);
    let baseline_tokens = estimate_tokens(baseline);
    candidate_tokens < baseline_tokens
        || (candidate_tokens == baseline_tokens && candidate.len() < baseline.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(source_cmd: &str, kind: Option<&str>, exit_code: i32) -> FilterContext {
        FilterContext::from_parts(
            source_cmd,
            Some("stdin"),
            kind,
            exit_code,
            false,
            false,
            None,
        )
    }

    #[test]
    fn test_generic_test_success_keeps_summary_lines() {
        let context = ctx("cargo test", Some("test"), 0);
        let raw = "running 3 tests\ntest alpha ... ok\ntest beta ... ok\ntest gamma ... ok\ntest result: ok. 3 passed; 0 failed; 0 ignored\n";

        let (filtered, filter_type) =
            filter_output(&context, raw).expect("should apply generic test filter");

        assert_eq!(filter_type, "generic:test");
        assert!(filtered.contains("running 3 tests"));
        assert!(filtered.contains("test result: ok. 3 passed"));
        assert!(!filtered.contains("test alpha ... ok"));
    }

    #[test]
    fn test_generic_error_extracts_relevant_lines() {
        let context = ctx("python script.py", Some("generic"), 1);
        let raw =
            "starting job\nloading config\nERROR: failed to connect\nDetails: timeout\nretrying\n";

        let (filtered, filter_type) =
            filter_output(&context, raw).expect("should apply generic error filter");

        assert_eq!(filter_type, "generic:error");
        assert!(filtered.contains("ERROR: failed to connect"));
        assert!(filtered.contains("Details: timeout"));
        assert!(!filtered.contains("loading config"));
    }

    #[test]
    fn test_generic_summary_keeps_head_sample_tail() {
        let context = ctx("python dump.py", Some("generic"), 0);
        let raw = (0..120)
            .flat_map(|idx| {
                [
                    format!("line {} alpha payload", idx),
                    format!("line {} beta payload", idx),
                    format!("line {} gamma payload", idx),
                ]
            })
            .collect::<Vec<_>>()
            .join("\n");

        let (filtered, filter_type) =
            filter_output(&context, &raw).expect("should apply summary fallback");

        assert_eq!(filter_type, "generic:summary");
        assert!(filtered.contains("line 0"));
        assert!(filtered.contains("line 119"));
        assert!(filtered.contains("showing first"));
        assert!(filtered.lines().count() <= SUMMARY_MAX_LINES);
    }

    #[test]
    fn test_generic_read_content_stays_passthrough() {
        let context = ctx("sed -n '1,120p' src/main.rs", Some("read"), 0);
        let raw = (0..150)
            .map(|idx| format!("fn line_{}() {{}}", idx))
            .collect::<Vec<_>>()
            .join("\n");

        assert!(filter_output(&context, &raw).is_none());
    }

    #[test]
    fn test_filter_piped_output_only_compacts_paths() {
        let context = FilterContext::from_parts(
            "python script.py | head -20",
            Some("command"),
            Some("generic"),
            0,
            true,
            false,
            None,
        );
        let raw = format!(
            "{}/src/main.rs:10\n{}/src/lib.rs:20\n",
            context.project_path, context.project_path
        );

        let (filtered, filter_type) = filter_piped_output(&context, &raw);

        assert_eq!(filter_type, "piped:generic");
        assert!(filtered.contains("src/main.rs:10"));
        assert!(!filtered.contains(&context.project_path));
    }

    #[test]
    fn test_dedup_consecutive_lines_collapses_runs() {
        let text = "warn\nwarn\nwarn\nok\n";
        assert_eq!(dedup_consecutive_lines(text), "warn (x3)\nok");
    }

    #[test]
    fn test_is_json_payload_detects_object_array_and_ndjson() {
        assert!(is_json_payload("{\"ok\": true, \"error_count\": 0}"));
        assert!(is_json_payload("  [\n  {\"a\": 1},\n  {\"a\": 2}\n]  "));
        assert!(is_json_payload("{\"i\":1}\n{\"i\":2}\n"));
        assert!(!is_json_payload(""));
        assert!(!is_json_payload("plain text\nline 2"));
        assert!(!is_json_payload("{not valid json}"));
        assert!(!is_json_payload("{\"i\":1}\nnot-json\n"));
        assert!(is_json_payload("\x1b[32m{\"ok\":true}\x1b[0m"));
    }

    #[test]
    fn test_generic_filter_passes_pretty_json_with_error_keys() {
        let items: Vec<String> = (0..25)
            .map(|i| format!("  {{\"id\": {}, \"error_count\": 0, \"warnings\": []}}", i))
            .collect();
        let json = format!(
            "{{\n\"errors\": [],\n\"items\": [\n{}\n]\n}}",
            items.join(",\n")
        );
        let context = ctx("python3 emit.py", Some("generic"), 0);
        assert!(filter_output(&context, &json).is_none());
    }
}
