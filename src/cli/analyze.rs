//! Opportunity detection and AI-assisted recipe generation.
//!
//! Finds commands with low savings, generates TOML recipes via Claude CLI,
//! and supports dry-run testing against captured learn samples.

use anyhow::{Context, Result};
use colored::Colorize;

use crate::{capture::learn, config, filter::recipes, filter::registry, tracking, utils};

pub fn run(
    ai: bool,
    save: bool,
    live_test: Option<String>,
    dry_run: Option<String>,
    cmd: Option<String>,
    project: Option<String>,
    prompt: Option<String>,
    model: String,
) -> Result<()> {
    if let Some(ref test_cmd) = live_test {
        return run_live_test(test_cmd, project.as_deref());
    }
    if let Some(ref pattern) = dry_run {
        return run_dry_run(pattern, project.as_deref());
    }

    let config = config::Config::load().unwrap_or_default();
    let db_path = config.resolve_db_path();

    if ai {
        return run_ai_suggest(&db_path, cmd, project, save, prompt, &model);
    }
    run_opportunities(&db_path, cmd, project)
}

fn resolve_project(project: Option<String>) -> Option<String> {
    project.map(|p| {
        if p == "." {
            std::env::current_dir()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_else(|_| ".".to_string())
        } else {
            p
        }
    })
}

fn run_opportunities(
    db_path: &std::path::Path,
    cmd: Option<String>,
    project: Option<String>,
) -> Result<()> {
    let tracker = tracking::Tracker::new(db_path).context("Failed to open tracking database")?;

    let project = resolve_project(project);
    let filter = tracking::QueryFilter::new().with_project(project.clone());

    let opportunities = tracker.get_low_savings(2, 50.0, &filter)?;

    let opportunities: Vec<_> = if let Some(ref pattern) = cmd {
        opportunities
            .into_iter()
            .filter(|o| o.base_cmd.contains(pattern.as_str()))
            .collect()
    } else {
        opportunities
    };

    if opportunities.is_empty() {
        println!("No savings opportunities found.");
        println!("\nThis means either:");
        println!("  - All tracked commands already have good savings");
        println!("  - Not enough data yet (need at least 2 runs per command)");
        println!("\nRun more commands through TPF to build up tracking data.");
        return Ok(());
    }

    println!("{}\n", "TPF Savings Opportunities".bold());
    println!(
        "  {:24} {:>6} {:>12} {:>8} {:>10} Project",
        "Command", "Runs", "Avg Tokens", "Savings", "Wasted"
    );
    println!("  {}", "-".repeat(78));

    let mut total_wasted = 0usize;
    for opp in &opportunities {
        let proj_name = opp.project.split('/').next_back().unwrap_or(&opp.project);
        let savings_str = format!("{:.1}%", opp.avg_savings_pct);
        let wasted_str = format_compact(opp.total_wasted);

        println!(
            "  {:24} {:>6} {:>12} {:>8} {:>10} {}",
            opp.base_cmd,
            opp.count,
            format_compact(opp.avg_input_tokens),
            if opp.avg_savings_pct < 40.0 {
                savings_str.red().to_string()
            } else {
                savings_str.yellow().to_string()
            },
            wasted_str,
            proj_name,
        );
        total_wasted += opp.total_wasted;
    }

    println!(
        "\n  Total opportunity: ~{} tokens recoverable\n",
        format_compact(total_wasted)
    );

    let proj_flag = project
        .as_deref()
        .and_then(|p| p.split('/').next_back())
        .map(|p| format!(" --project {}", p))
        .unwrap_or_default();

    println!("  Next steps:");
    println!("    tpf analyze --ai{}    # AI-suggest recipes", proj_flag);
    println!("    vim ~/.config/tpf/recipes/            # Manual recipe creation");

    Ok(())
}

fn run_ai_suggest(
    db_path: &std::path::Path,
    cmd: Option<String>,
    project: Option<String>,
    save: bool,
    user_guidance: Option<String>,
    model: &str,
) -> Result<()> {
    let tracker = tracking::Tracker::new(db_path).context("Failed to open tracking database")?;

    let project = resolve_project(project);
    let filter = tracking::QueryFilter::new().with_project(project.clone());

    let opportunities = tracker.get_low_savings(2, 50.0, &filter)?;

    let target = if let Some(ref pattern) = cmd {
        opportunities
            .into_iter()
            .find(|o| o.base_cmd.contains(pattern.as_str()))
    } else {
        opportunities.into_iter().next()
    };

    let target = match target {
        Some(t) => t,
        None => {
            println!("No low-savings commands found to analyze.");
            return Ok(());
        }
    };

    eprintln!(
        "Analyzing: {} ({} runs, {:.1}% savings, {} wasted tokens)",
        target.base_cmd, target.count, target.avg_savings_pct, target.total_wasted
    );

    let sample_pattern = regex::escape(&target.base_cmd);
    let samples = learn::find_samples_detailed(&sample_pattern, 5);

    let proj_name = project
        .as_deref()
        .and_then(|p| p.split('/').next_back())
        .unwrap_or("any");

    let context_prompt = build_prompt(
        &target.base_cmd,
        proj_name,
        target.count,
        target.avg_input_tokens,
        target.avg_savings_pct,
        &samples,
        user_guidance.as_deref(),
    );

    check_claude_available()?;

    if save {
        // One-shot mode: capture output and save
        eprintln!("Calling Claude CLI (batch mode)...");
        let response = call_claude_batch(&context_prompt, model)?;

        let toml_block = extract_toml_block(&response)?;
        let validation = validate_recipe_toml(&toml_block);

        println!("\n{}\n", "Suggested recipe:".bold());
        println!("```toml");
        println!("schema_version = 1\n");
        println!("{}", toml_block);
        println!("```");

        if let Err(ref e) = validation {
            eprintln!("\n{}: {}", "Warning".yellow(), e);
            eprintln!("Recipe may need manual editing before use.");
        }

        let filename = if proj_name != "any" {
            format!("{}.toml", proj_name)
        } else {
            let slug: String = target
                .base_cmd
                .chars()
                .map(|c| if c.is_alphanumeric() { c } else { '-' })
                .collect();
            format!("{}.toml", slug.trim_matches('-'))
        };

        let recipes_dir = dirs::home_dir()
            .ok_or_else(|| anyhow::anyhow!("no home dir"))?
            .join(".config/tpf/recipes");
        std::fs::create_dir_all(&recipes_dir).context("Failed to create recipes directory")?;

        let filepath = recipes_dir.join(&filename);
        let content = format!("schema_version = 1\n\n{}\n", toml_block);

        if filepath.exists() {
            let existing = std::fs::read_to_string(&filepath)?;
            std::fs::write(
                &filepath,
                format!("{}\n\n{}\n", existing.trim_end(), toml_block),
            )?;
            println!("\nAppended to: {}", filepath.display());
        } else {
            std::fs::write(&filepath, &content)?;
            println!("\nWritten to: {}", filepath.display());
        }
    } else {
        // Interactive mode: launch claude chat session with context
        // Claude uses `tpf recipe-install` to save — no direct file editing
        let save_flag = if proj_name != "any" {
            format!(" --project {}", proj_name)
        } else {
            String::new()
        };
        let system_suffix = format!(
            r#"IMPORTANT: When the user is satisfied with a recipe, save it by running this Bash command:

cat <<'RECIPE_EOF' | tpf recipe-install{save_flag}
<the complete recipe TOML here, including schema_version = 1>
RECIPE_EOF

Do NOT use Write or Edit tools to create recipe files. Always use the `tpf recipe-install` command above — it validates regex patterns and places the file correctly.

You can run `tpf recipe-install` multiple times as you iterate. Each call validates and saves.
You can run `tpf recipes` to list currently active recipes.
You can run `tpf analyze --dry-run "command pattern"` to test recipes against learn samples."#
        );

        eprintln!("Launching Claude chat (model: {})...\n", model);
        launch_claude_interactive(&context_prompt, model, &system_suffix)?;
    }

    Ok(())
}

fn run_live_test(test_cmd: &str, project_filter: Option<&str>) -> Result<()> {
    println!("Running: {}", test_cmd);

    let parts: Vec<&str> = test_cmd.split_whitespace().collect();
    if parts.is_empty() {
        anyhow::bail!("Empty command");
    }

    let (stdout, stderr, exit_code) = utils::execute_command(parts[0], &parts[1..])
        .with_context(|| format!("Failed to execute: {}", test_cmd))?;

    let raw = if !stderr.is_empty() && !stdout.is_empty() {
        format!("{}\n{}", stderr, stdout)
    } else if !stderr.is_empty() {
        stderr
    } else {
        stdout
    };

    let recipe_book = recipes::RecipeBook::load();
    let project = match project_filter {
        Some(p) if p == "." => std::env::current_dir()
            .map(|pp| pp.to_string_lossy().into_owned())
            .unwrap_or_default(),
        Some(p) => {
            if p.starts_with('/') {
                p.to_string()
            } else {
                format!("/project/{}", p)
            }
        }
        None => utils::resolve_project_root(),
    };
    let mut context = crate::filter::context::FilterContext::from_parts(
        test_cmd,
        Some("analyze-live-test"),
        None,
        exit_code,
        false,
        false,
        None,
    );
    context.project_path = project.clone();
    let (filtered, filter_type) = registry::filter_output(&context, &raw, &recipe_book);

    let input_tokens = utils::estimate_tokens(&raw);
    let output_tokens = utils::estimate_tokens(&filtered);
    let saved = input_tokens.saturating_sub(output_tokens);
    let pct = if input_tokens > 0 {
        (saved as f64 / input_tokens as f64) * 100.0
    } else {
        0.0
    };

    println!("\n--- Results ---");
    println!("Exit code:     {}", exit_code);
    println!("Filter type:   {}", filter_type);
    println!("Raw tokens:    {}", input_tokens);
    println!("Output tokens: {}", output_tokens);
    println!(
        "Savings:       {} ({:.1}%)",
        saved,
        if pct >= 70.0 {
            format!("{:.1}%", pct).green().to_string()
        } else if pct >= 40.0 {
            format!("{:.1}%", pct).yellow().to_string()
        } else {
            format!("{:.1}%", pct).red().to_string()
        }
    );

    println!("\n--- Filtered output ---");
    println!("{}", filtered);

    Ok(())
}

fn run_dry_run(pattern: &str, project_filter: Option<&str>) -> Result<()> {
    let samples = learn::find_samples_detailed(pattern, 5);

    if samples.is_empty() {
        println!("No learn samples found matching '{}'.", pattern);
        println!("\nCapture samples first: TPF_LEARN=1 tpf {}", pattern);
        return Ok(());
    }

    let recipe_book = recipes::RecipeBook::load();
    let project = match project_filter {
        Some(p) if p == "." => std::env::current_dir()
            .map(|pp| pp.to_string_lossy().into_owned())
            .unwrap_or_default(),
        Some(p) => {
            if p.starts_with('/') {
                p.to_string()
            } else {
                format!("/project/{}", p)
            }
        }
        None => utils::resolve_project_root(),
    };

    println!(
        "Testing {} learn sample(s) against active recipes:\n",
        samples.len()
    );

    for (i, sample) in samples.iter().enumerate() {
        // Read full file content (not the truncated version used for AI prompts)
        let raw_content =
            std::fs::read_to_string(&sample.raw_path).unwrap_or_else(|_| sample.content.clone());

        let mut context = crate::filter::context::FilterContext::from_parts(
            &sample.full_command,
            Some("analyze-dry-run"),
            None,
            0,
            false,
            false,
            None,
        );
        context.project_path = project.clone();
        let (filtered, filter_type) = registry::filter_output(&context, &raw_content, &recipe_book);

        let input_tokens = utils::estimate_tokens(&raw_content);
        let output_tokens = utils::estimate_tokens(&filtered);
        let saved = input_tokens.saturating_sub(output_tokens);
        let pct = if input_tokens > 0 {
            (saved as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };

        println!(
            "  Sample {} — {}",
            i + 1,
            utils::truncate(&sample.full_command, 60)
        );
        println!(
            "    {} tokens -> {} tokens ({} saved, {:.1}%) [{}]",
            input_tokens, output_tokens, saved, pct, filter_type
        );
    }

    Ok(())
}

fn check_claude_available() -> Result<()> {
    let which = std::process::Command::new("which").arg("claude").output();
    if which.is_err() || !which.as_ref().map(|o| o.status.success()).unwrap_or(false) {
        anyhow::bail!(
            "Claude CLI not found. Install: https://docs.anthropic.com/claude-code\n\
             Or create recipes manually: ~/.config/tpf/recipes/"
        );
    }
    Ok(())
}

/// One-shot mode: capture output for --save
fn call_claude_batch(prompt: &str, model: &str) -> Result<String> {
    let output = std::process::Command::new("claude")
        .args(["-p", prompt, "--model", model, "--effort", "max"])
        .output()
        .context("Failed to run claude CLI")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("claude CLI failed: {}", stderr);
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Interactive mode: exec into claude chat session with context pre-loaded.
/// Uses --append-system-prompt to instruct Claude to save via `tpf recipe-install`.
fn launch_claude_interactive(prompt: &str, model: &str, system_suffix: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new("claude")
            .args([
                "--model",
                model,
                "--effort",
                "max",
                "--append-system-prompt",
                system_suffix,
                prompt,
            ])
            .exec();
        // exec only returns on error
        anyhow::bail!("Failed to launch claude: {}", err);
    }

    #[cfg(not(unix))]
    {
        let status = std::process::Command::new("claude")
            .args([
                "--model",
                model,
                "--effort",
                "max",
                "--append-system-prompt",
                system_suffix,
                prompt,
            ])
            .stdin(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit())
            .status()
            .context("Failed to launch claude")?;
        if !status.success() {
            anyhow::bail!("claude exited with status: {}", status);
        }
        Ok(())
    }
}

fn extract_toml_block(response: &str) -> Result<String> {
    // 1. Try ```toml ... ``` code fence
    if let Some(start) = response.find("```toml") {
        if let Some(end) = response[start + 7..].find("```") {
            return Ok(response[start + 7..start + 7 + end].trim().to_string());
        }
    }
    // 2. Try parsing entire response as TOML
    if toml::from_str::<toml::Value>(response).is_ok() {
        return Ok(response.trim().to_string());
    }
    // 3. Find first line starting with [[
    let lines: Vec<&str> = response.lines().collect();
    if let Some(start) = lines.iter().position(|l| l.trim().starts_with("[[")) {
        return Ok(lines[start..].join("\n"));
    }
    anyhow::bail!("Could not extract TOML from Claude response")
}

fn validate_recipe_toml(toml_str: &str) -> Result<()> {
    let full = format!("schema_version = 1\n\n{}", toml_str);
    let parsed: toml::Value = toml::from_str(&full).context("Invalid TOML syntax")?;

    let recipes = parsed
        .get("recipes")
        .and_then(|r| r.as_array())
        .ok_or_else(|| anyhow::anyhow!("No [[recipes]] array found"))?;

    for recipe in recipes {
        let name = recipe
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("unnamed");

        if let Some(pattern) = recipe.get("match_command").and_then(|m| m.as_str()) {
            regex::Regex::new(pattern).with_context(|| {
                format!("Bad match_command regex in recipe '{}': {}", name, pattern)
            })?;
        }

        if let Some(filter) = recipe.get("filter") {
            if let Some(patterns) = filter.get("remove_lines").and_then(|r| r.as_array()) {
                for p in patterns {
                    if let Some(s) = p.as_str() {
                        regex::Regex::new(s).with_context(|| {
                            format!("Bad remove_lines regex in recipe '{}': {}", name, s)
                        })?;
                    }
                }
            }
            if let Some(patterns) = filter.get("keep_lines").and_then(|r| r.as_array()) {
                for p in patterns {
                    if let Some(s) = p.as_str() {
                        regex::Regex::new(s).with_context(|| {
                            format!("Bad keep_lines regex in recipe '{}': {}", name, s)
                        })?;
                    }
                }
            }
            if let Some(replacements) = filter.get("replace").and_then(|r| r.as_array()) {
                for r in replacements {
                    if let Some(p) = r.get("pattern").and_then(|v| v.as_str()) {
                        regex::Regex::new(p).with_context(|| {
                            format!("Bad replace regex in recipe '{}': {}", name, p)
                        })?;
                    }
                }
            }
        }
    }

    Ok(())
}

fn build_prompt(
    cmd_pattern: &str,
    project: &str,
    count: usize,
    avg_tokens: usize,
    savings_pct: f64,
    samples: &[learn::LearnSample],
    user_guidance: Option<&str>,
) -> String {
    let sample_section = if samples.is_empty() {
        "No raw output samples available. You'll need to reason about common output patterns for this command type.\n\nTo capture samples: TPF_LEARN=1 tpf <command>".to_string()
    } else {
        let mut section = String::new();

        // List all raw file paths so Claude can read full content
        section.push_str("### Learn data files (read these for full output):\n");
        for s in samples {
            section.push_str(&format!(
                "  - {} ({} tokens): {}\n",
                s.full_command, s.tokens, s.raw_path
            ));
        }

        // Embed a preview of the first 2 samples
        let preview_count = samples.len().min(2);
        section.push_str(&format!(
            "\n### Preview of first {} sample(s) (truncated — read the files above for complete output):\n",
            preview_count
        ));
        for (i, s) in samples.iter().take(preview_count).enumerate() {
            let truncated = utils::truncate(&s.content, 3000);
            section.push_str(&format!(
                "\n--- Sample {} ({} tokens, command: {}) ---\n{}\n",
                i + 1,
                s.tokens,
                s.full_command,
                truncated
            ));
        }
        section
    };

    let match_project_line = if project != "any" {
        format!("match_project = \"{}\"", project)
    } else {
        "# match_project = \"project_name\"    # uncomment and set if project-specific".to_string()
    };

    let guidance_section = match user_guidance {
        Some(g) => format!(
            "\n## What the user cares about\n\n{}\n\nThis is the most important input. The user knows what's signal and what's noise in their workflow. Weight this heavily.\n",
            g
        ),
        None => String::new(),
    };

    format!(
        r#"## TPF Reference

{guide}

---

I need you to analyze command output and design filter recipes for TPF (Token Proxy Filter). TPF sits between CLI tools and LLMs — it filters command output before it reaches the context window, saving tokens on every invocation.

The command `{cmd_pattern}` runs {count} times with avg {avg_tokens} tokens and only {savings_pct:.1}% savings currently. That's a lot of wasted context.

Project: {project}
{guidance_section}
Here is actual captured output from this command:
{sample_section}

I need you to do a deep analysis:

1. STUDY the raw output above carefully. What is the actual structure? Identify every distinct pattern — line prefixes, JSON structure, tabular columns, repeated boilerplate, metadata vs content.

2. SEPARATE signal from noise. For each pattern you identified: is this something an engineer needs to see when debugging, or is it filler that just burns tokens? Be specific about which lines/fields carry information and which don't.

3. DECIDE on a filtering strategy. Given what you found:
   - Would `remove_lines` (blacklist noise patterns) or `keep_lines` (whitelist signal patterns) be more effective? Why?
   - Are there distinct subcommand variations (e.g. `docker logs` vs `docker ps`) that need separate recipes with different match_command patterns?
   - What max_lines cap makes sense for this type of output? Should it keep the first lines (head), last lines (tail), or both ends?

4. DESIGN the regex patterns. For each pattern, write the actual Rust regex that would match it. Think about edge cases — will the regex be too greedy? Too narrow? Test it mentally against the sample output above.

5. OUTPUT one or more recipes in this exact TOML format:

```toml
[[recipes]]
name = "descriptive-kebab-case-name"
description = "What this filter does and why"
match_command = "^regex_matching_the_specific_command"
{match_project_line}
# match_flags = ["--porcelain"]          # optional: require these flags
# exclude_flags = ["--oneline"]          # optional: skip when these flags are present
# passthrough_args = ["--raw"]           # optional: bypass recipe filtering for exact args/flags

[recipes.filter]
strip_ansi = true
remove_lines = ["regex1", "regex2"]     # remove entire lines matching these
# keep_lines = ["regex1", "regex2"]     # OR keep ONLY lines matching these
replace = [                              # regex substitution WITHIN each line
  {{ pattern = "^\\S+\\s+\\|\\s+", replacement = "" }},                         # strip container prefix
  {{ pattern = "^\\{{\"message\":\"([^\"]*)\".*\\}}$", replacement = "$1" }},    # extract JSON field
]
remove_blank_lines = true
max_lines = 50
lines_from = "tail"   # "head" (default), "tail", or "both"
# json_extract = ["message", "meta.status"]   # optional structured extraction
# json_schema = true                           # optional schema-only output
# stats_extract = "diff"                       # optional summary stats

# [recipes.on_success]                         # optional exit-code branch
# keep_lines = ["^test result", "^ok\\b"]

# [recipes.on_failure]                         # optional exit-code branch
# keep_lines = ["^error", "^FAIL", "^FAILED", "panic"]
```

Technical notes on the TOML format:
- Regexes use Rust regex syntax — backslashes must be doubled in TOML: `\\s`, `\\d`, `\\b`
- `remove_lines` removes entire lines matching ANY pattern
- `keep_lines` keeps ONLY lines matching at least one pattern (use one or the other)
- `replace` does regex find-and-replace WITHIN each line — use `$1`, `$2` for capture groups. Empty `replacement` = delete the match. This is how you strip prefixes, extract JSON fields, remove inline noise.
- `max_lines` truncates output to N lines. `lines_from` controls which end:
  - `"head"` (default): keep first N lines — good for build output, test results
  - `"tail"`: keep last N lines — good for streaming logs (docker logs, server logs)
  - `"both"`: keep first N/2 + last N/2 lines — good for seeing both header and recent output
- Pipeline order: strip_ansi → remove_lines → keep_lines → replace → structured transforms (stats/json) → remove_blank_lines → max_lines+lines_from
- If output becomes empty after filtering, TPF shows "[N lines filtered by recipe 'name']"

Target 50-80% token savings. Be aggressive on noise. Never filter: errors, warnings, status changes, failure messages."#,
        guide = crate::guide::AGENT_GUIDE,
    )
}

fn format_compact(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        format!("{}", n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_toml_code_fence() {
        let response = "Here is the recipe:\n```toml\n[[recipes]]\nname = \"test\"\nmatch_command = \".*\"\n[recipes.filter]\nstrip_ansi = true\n```\nDone!";
        let result = extract_toml_block(response).expect("should extract");
        assert!(result.contains("[[recipes]]"));
        assert!(result.contains("name = \"test\""));
    }

    #[test]
    fn test_extract_toml_raw() {
        let response =
            "[[recipes]]\nname = \"test\"\nmatch_command = \".*\"\n\n[recipes.filter]\nstrip_ansi = true";
        let result = extract_toml_block(response).expect("should extract");
        assert!(result.contains("[[recipes]]"));
    }

    #[test]
    fn test_extract_toml_bracket_line() {
        let response = "Here's what I suggest:\n\n[[recipes]]\nname = \"test\"\nmatch_command = \".*\"\n[recipes.filter]\nstrip_ansi = true";
        let result = extract_toml_block(response).expect("should extract");
        assert!(result.starts_with("[[recipes]]"));
    }

    #[test]
    fn test_extract_toml_fails_on_garbage() {
        let response = "I don't know what to do with this command.";
        assert!(extract_toml_block(response).is_err());
    }

    #[test]
    fn test_validate_recipe_toml_valid() {
        let toml_str = r#"[[recipes]]
name = "test"
description = "Test recipe"
match_command = "^ssh"

[recipes.filter]
strip_ansi = true
remove_lines = ["healthcheck", "^\\s*$"]
max_lines = 50"#;
        assert!(validate_recipe_toml(toml_str).is_ok());
    }

    #[test]
    fn test_validate_recipe_toml_bad_regex() {
        let toml_str = r#"[[recipes]]
name = "test"
match_command = "[invalid"

[recipes.filter]
strip_ansi = true"#;
        assert!(validate_recipe_toml(toml_str).is_err());
    }

    fn make_sample(cmd: &str, content: &str, path: &str) -> learn::LearnSample {
        learn::LearnSample {
            full_command: cmd.to_string(),
            content: content.to_string(),
            raw_path: path.to_string(),
            filtered_path: String::new(),
            tokens: crate::utils::estimate_tokens(content),
        }
    }

    #[test]
    fn test_build_prompt_with_samples() {
        let samples = vec![make_sample(
            "ssh server docker ps",
            "CONTAINER ID  IMAGE  STATUS\nabc123  nginx  Up 2 hours",
            "/tmp/learn/ssh/raw.txt",
        )];
        let prompt = build_prompt("ssh", "my-project", 10, 500, 0.0, &samples, None);
        assert!(prompt.contains("ssh"));
        assert!(prompt.contains("my-project"));
        assert!(prompt.contains("10 times"));
        assert!(prompt.contains("Sample 1"));
        assert!(prompt.contains("CONTAINER ID"));
        assert!(prompt.contains("STUDY the raw output"));
        // Should include file path for Claude to read
        assert!(prompt.contains("/tmp/learn/ssh/raw.txt"));
    }

    #[test]
    fn test_build_prompt_without_samples() {
        let prompt = build_prompt("docker ps", "any", 5, 200, 0.0, &[], None);
        assert!(prompt.contains("reason about common output patterns"));
        assert!(prompt.contains("TPF_LEARN=1"));
    }

    #[test]
    fn test_build_prompt_with_guidance() {
        let prompt = build_prompt(
            "ssh",
            "my-project",
            10,
            500,
            0.0,
            &[],
            Some("These are JSON docker logs. I only care about the message field, not the envelope."),
        );
        assert!(prompt.contains("JSON docker logs"));
        assert!(prompt.contains("message field"));
        assert!(prompt.contains("What the user cares about"));
    }

    #[test]
    fn test_format_compact() {
        assert_eq!(format_compact(500), "500");
        assert_eq!(format_compact(1500), "1.5K");
        assert_eq!(format_compact(22086), "22.1K");
        assert_eq!(format_compact(1_500_000), "1.5M");
    }

    #[test]
    fn test_resolve_project_dot() {
        let result = resolve_project(Some(".".to_string()));
        assert!(result.is_some());
        let val = result.unwrap();
        assert!(
            val.starts_with('/') || val != ".",
            "Expected resolved path, got: {}",
            val
        );
    }

    #[test]
    fn test_resolve_project_name() {
        assert_eq!(
            resolve_project(Some("my-project".to_string())).as_deref(),
            Some("my-project")
        );
    }

    #[test]
    fn test_resolve_project_none() {
        assert!(resolve_project(None).is_none());
    }
}
