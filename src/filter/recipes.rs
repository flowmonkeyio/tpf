//! TOML recipe engine — user-defined filters loaded from `~/.config/tpf/recipes/*.toml`.
//!
//! Recipes are matched by command regex and optional project scope. The filter
//! pipeline runs in order: strip_ansi → remove_lines → keep_lines → replace →
//! multiline_replace → structured transforms (stats/json) → remove_blank_lines →
//! max_lines → on_empty.
//! On any error, raw output is returned unchanged.

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::path::PathBuf;

use crate::filter::context::FilterContext;
use crate::utils::strip_ansi;

const SCHEMA_VERSION: u32 = 1;

#[derive(Deserialize)]
struct RecipeFile {
    schema_version: Option<u32>,
    #[serde(default)]
    recipes: Vec<RawRecipe>,
}

#[derive(Deserialize)]
struct RawRecipe {
    name: String,
    #[serde(default)]
    description: String,
    match_command: String,
    match_project: Option<String>,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    match_flags: Vec<String>,
    #[serde(default)]
    exclude_flags: Vec<String>,
    #[serde(default)]
    passthrough_args: Vec<String>,
    #[serde(default)]
    filter: Option<RawFilter>,
    on_success: Option<RawFilter>,
    on_failure: Option<RawFilter>,
}

#[derive(Deserialize, Clone)]
struct RawSubstitution {
    pattern: String,
    #[serde(default)]
    replacement: String,
}

#[derive(Deserialize, Default, Clone)]
struct RawFilter {
    #[serde(default)]
    strip_ansi: bool,
    #[serde(default)]
    remove_lines: Vec<String>,
    #[serde(default)]
    keep_lines: Vec<String>,
    #[serde(default)]
    replace: Vec<RawSubstitution>,
    #[serde(default)]
    multiline_replace: Vec<RawSubstitution>,
    #[serde(default)]
    remove_blank_lines: bool,
    max_lines: Option<usize>,
    /// Which end to keep: "head" (default), "tail", or "both".
    lines_from: Option<String>,
    on_empty: Option<String>,
    /// Custom truncation message template. Variables: {total_lines}, {shown_lines}.
    truncation_hint: Option<String>,
    #[serde(default)]
    json_extract: Vec<String>,
    #[serde(default)]
    json_schema: bool,
    #[serde(default)]
    ndjson_stream: bool,
    stats_extract: Option<String>,
}

/// Which end of the output to keep when max_lines truncates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LinesFrom {
    /// Keep first N lines (default, backward compatible).
    #[default]
    Head,
    /// Keep last N lines (useful for streaming output like docker logs).
    Tail,
    /// Keep first N/2 + last N/2 lines (see both ends).
    Both,
}

impl LinesFrom {
    fn parse(s: Option<&str>) -> Self {
        match s.map(|s| s.to_lowercase()).as_deref() {
            Some("tail") => LinesFrom::Tail,
            Some("both") => LinesFrom::Both,
            _ => LinesFrom::Head,
        }
    }
}

struct Substitution {
    pattern: Regex,
    replacement: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatsExtract {
    Diff,
}

struct RecipeBranch {
    strip_ansi: bool,
    remove_line_res: Vec<Regex>,
    keep_line_res: Vec<Regex>,
    substitutions: Vec<Substitution>,
    multiline_substitutions: Vec<Substitution>,
    remove_blank_lines: bool,
    max_lines: Option<usize>,
    lines_from: LinesFrom,
    on_empty: Option<String>,
    truncation_hint: Option<String>,
    json_extract: Vec<String>,
    json_schema: bool,
    ndjson_stream: bool,
    stats_extract: Option<StatsExtract>,
}

pub struct Recipe {
    pub name: String,
    pub description: String,
    command_re: Regex,
    project_component: Option<String>,
    pub is_project_scoped: bool,
    match_flags: Vec<String>,
    exclude_flags: Vec<String>,
    passthrough_args: Vec<String>,
    strip_ansi: bool,
    remove_line_res: Vec<Regex>,
    keep_line_res: Vec<Regex>,
    substitutions: Vec<Substitution>,
    multiline_substitutions: Vec<Substitution>,
    remove_blank_lines: bool,
    max_lines: Option<usize>,
    lines_from: LinesFrom,
    on_empty: Option<String>,
    truncation_hint: Option<String>,
    json_extract: Vec<String>,
    json_schema: bool,
    ndjson_stream: bool,
    stats_extract: Option<StatsExtract>,
    on_success: Option<RecipeBranch>,
    on_failure: Option<RecipeBranch>,
}

pub struct RecipeBook {
    project_scoped: Vec<Recipe>,
    global: Vec<Recipe>,
    pub warnings: Vec<String>,
}

pub enum RecipeMatch<'a> {
    Apply(&'a Recipe),
    Passthrough(&'a Recipe),
}

fn recipes_dir() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join(".config/tpf/recipes"))
}

fn raw_filter_variants<'a>(raw: &'a RawRecipe) -> Vec<(&'static str, &'a RawFilter)> {
    let mut variants = Vec::new();
    if let Some(filter) = raw.filter.as_ref() {
        variants.push(("filter", filter));
    }
    if let Some(filter) = raw.on_success.as_ref() {
        variants.push(("on_success", filter));
    }
    if let Some(filter) = raw.on_failure.as_ref() {
        variants.push(("on_failure", filter));
    }
    variants
}

fn parse_stats_extract(raw: Option<&str>) -> Result<Option<StatsExtract>> {
    match raw.map(|value| value.trim().to_ascii_lowercase()) {
        None => Ok(None),
        Some(value) if value.is_empty() => Ok(None),
        Some(value) if value == "diff" => Ok(Some(StatsExtract::Diff)),
        Some(value) => anyhow::bail!("unsupported stats_extract '{}'", value),
    }
}

fn compile_filter(raw: &RawFilter, recipe_name: &str) -> Result<RecipeBranch> {
    let mut remove_line_res = Vec::new();
    for pattern in &raw.remove_lines {
        remove_line_res.push(Regex::new(pattern).with_context(|| {
            format!(
                "recipe '{}': bad remove_lines regex '{}'",
                recipe_name, pattern
            )
        })?);
    }

    let mut keep_line_res = Vec::new();
    for pattern in &raw.keep_lines {
        keep_line_res.push(Regex::new(pattern).with_context(|| {
            format!(
                "recipe '{}': bad keep_lines regex '{}'",
                recipe_name, pattern
            )
        })?);
    }

    let mut substitutions = Vec::new();
    for raw_sub in &raw.replace {
        let pattern = Regex::new(&raw_sub.pattern).with_context(|| {
            format!(
                "recipe '{}': bad replace regex '{}'",
                recipe_name, raw_sub.pattern
            )
        })?;
        substitutions.push(Substitution {
            pattern,
            replacement: raw_sub.replacement.clone(),
        });
    }

    let mut multiline_substitutions = Vec::new();
    for raw_sub in &raw.multiline_replace {
        let pattern_str = if raw_sub.pattern.starts_with("(?s)") {
            raw_sub.pattern.clone()
        } else {
            format!("(?s){}", raw_sub.pattern)
        };
        let pattern = Regex::new(&pattern_str).with_context(|| {
            format!(
                "recipe '{}': bad multiline_replace regex '{}'",
                recipe_name, raw_sub.pattern
            )
        })?;
        multiline_substitutions.push(Substitution {
            pattern,
            replacement: raw_sub.replacement.clone(),
        });
    }

    Ok(RecipeBranch {
        strip_ansi: raw.strip_ansi,
        remove_line_res,
        keep_line_res,
        substitutions,
        multiline_substitutions,
        remove_blank_lines: raw.remove_blank_lines,
        max_lines: raw.max_lines,
        lines_from: LinesFrom::parse(raw.lines_from.as_deref()),
        on_empty: raw.on_empty.clone(),
        truncation_hint: raw.truncation_hint.clone(),
        json_extract: raw.json_extract.clone(),
        json_schema: raw.json_schema,
        ndjson_stream: raw.ndjson_stream,
        stats_extract: parse_stats_extract(raw.stats_extract.as_deref())?,
    })
}

/// Read recipe TOML from stdin, validate all regex patterns, write to recipes dir.
/// Used by `tpf recipe-install` — the command that Claude calls instead of editing files directly.
pub fn install_from_stdin(project: Option<String>, filename: Option<String>) -> Result<()> {
    use std::io::Read;

    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .context("Failed to read from stdin")?;

    let input = input.trim();
    if input.is_empty() {
        anyhow::bail!("No recipe TOML provided on stdin");
    }

    // Ensure it has schema_version
    let toml_content = if input.contains("schema_version") {
        input.to_string()
    } else {
        format!("schema_version = 1\n\n{}", input)
    };

    // Validate: parse as TOML
    let recipe_file: RecipeFile =
        toml::from_str(&toml_content).context("Invalid recipe TOML syntax")?;

    match recipe_file.schema_version {
        Some(1) => {}
        Some(v) => anyhow::bail!("Unknown schema_version: {}", v),
        None => anyhow::bail!("Missing schema_version"),
    }

    if recipe_file.recipes.is_empty() {
        anyhow::bail!("No [[recipes]] entries found in input");
    }

    // Validate all regex patterns
    let mut recipe_names = Vec::new();
    for raw in &recipe_file.recipes {
        Regex::new(&raw.match_command).with_context(|| {
            format!(
                "Bad match_command regex in '{}': {}",
                raw.name, raw.match_command
            )
        })?;
        if raw_filter_variants(raw).is_empty() {
            anyhow::bail!(
                "Recipe '{}' must define [recipes.filter], [recipes.on_success], or [recipes.on_failure]",
                raw.name
            );
        }
        for (variant, filter) in raw_filter_variants(raw) {
            for p in &filter.remove_lines {
                Regex::new(p).with_context(|| {
                    format!(
                        "Bad {}.remove_lines regex in '{}': {}",
                        variant, raw.name, p
                    )
                })?;
            }
            for p in &filter.keep_lines {
                Regex::new(p).with_context(|| {
                    format!("Bad {}.keep_lines regex in '{}': {}", variant, raw.name, p)
                })?;
            }
            for sub in &filter.replace {
                Regex::new(&sub.pattern).with_context(|| {
                    format!(
                        "Bad {}.replace regex in '{}': {}",
                        variant, raw.name, sub.pattern
                    )
                })?;
            }
            for sub in &filter.multiline_replace {
                let pattern_str = if sub.pattern.starts_with("(?s)") {
                    sub.pattern.clone()
                } else {
                    format!("(?s){}", sub.pattern)
                };
                Regex::new(&pattern_str).with_context(|| {
                    format!(
                        "Bad {}.multiline_replace regex in '{}': {}",
                        variant, raw.name, sub.pattern
                    )
                })?;
            }
            parse_stats_extract(filter.stats_extract.as_deref())
                .with_context(|| format!("Bad {}.stats_extract in '{}'", variant, raw.name))?;
        }
        recipe_names.push(raw.name.clone());
    }

    // Determine output filename
    let fname = if let Some(f) = filename {
        if f.ends_with(".toml") {
            f
        } else {
            format!("{}.toml", f)
        }
    } else if let Some(ref p) = project {
        format!("{}.toml", p)
    } else {
        // Derive from first recipe name
        let slug: String = recipe_names[0]
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        format!("{}.toml", slug.trim_matches('-'))
    };

    let dir = recipes_dir().ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?;
    std::fs::create_dir_all(&dir).context("Failed to create recipes directory")?;

    let filepath = dir.join(&fname);

    if filepath.exists() {
        // Replace entire file (input is a complete TOML with schema_version + all recipes)
        std::fs::write(&filepath, format!("{}\n", toml_content))?;
        eprintln!(
            "tpf: replaced {} with {} recipe(s)",
            filepath.display(),
            recipe_names.len(),
        );
    } else {
        std::fs::write(&filepath, format!("{}\n", toml_content))?;
        eprintln!(
            "tpf: installed {} recipe(s) to {}",
            recipe_names.len(),
            filepath.display()
        );
    }

    for name in &recipe_names {
        eprintln!("tpf: + {}", name);
    }

    Ok(())
}

impl RecipeBook {
    /// Load recipes from ~/.config/tpf/recipes/*.toml
    /// Returns empty book if dir doesn't exist (fast path: one stat call)
    pub fn load() -> Self {
        let mut book = RecipeBook {
            project_scoped: Vec::new(),
            global: Vec::new(),
            warnings: Vec::new(),
        };

        let dir = match recipes_dir() {
            Some(d) => d,
            None => return book,
        };
        if !dir.exists() {
            return book;
        }

        let mut files: Vec<_> = match std::fs::read_dir(&dir) {
            Ok(entries) => entries
                .filter_map(|e| e.ok())
                .filter(|e| {
                    e.path()
                        .extension()
                        .map(|ext| ext == "toml")
                        .unwrap_or(false)
                })
                .collect(),
            Err(_) => return book,
        };
        files.sort_by_key(|e| e.file_name());

        for entry in files {
            let path = entry.path();
            let fname = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();

            let content = match std::fs::read_to_string(&path) {
                Ok(c) => c,
                Err(e) => {
                    book.warnings
                        .push(format!("recipes/{}: read error: {}", fname, e));
                    continue;
                }
            };

            let recipe_file: RecipeFile = match toml::from_str(&content) {
                Ok(f) => f,
                Err(e) => {
                    book.warnings
                        .push(format!("recipes/{}: parse error: {}", fname, e));
                    continue;
                }
            };

            match recipe_file.schema_version {
                Some(SCHEMA_VERSION) => {}
                Some(v) => {
                    book.warnings
                        .push(format!("recipes/{}: unknown schema_version {}", fname, v));
                    continue;
                }
                None => {
                    book.warnings
                        .push(format!("recipes/{}: missing schema_version", fname));
                    continue;
                }
            }

            for raw in recipe_file.recipes {
                if raw.disabled {
                    continue;
                }

                let command_re = match Regex::new(&raw.match_command) {
                    Ok(re) => re,
                    Err(e) => {
                        book.warnings.push(format!(
                            "recipe '{}': bad match_command regex: {}",
                            raw.name, e
                        ));
                        continue;
                    }
                };

                if raw_filter_variants(&raw).is_empty() {
                    book.warnings.push(format!(
                        "recipe '{}': missing filter configuration (expected filter, on_success, or on_failure)",
                        raw.name
                    ));
                    continue;
                }

                let default_filter = raw.filter.clone().unwrap_or_default();
                let default_branch = match compile_filter(&default_filter, &raw.name) {
                    Ok(branch) => branch,
                    Err(e) => {
                        book.warnings.push(e.to_string());
                        continue;
                    }
                };
                let on_success = match raw.on_success {
                    Some(filter) => match compile_filter(&filter, &raw.name) {
                        Ok(branch) => Some(branch),
                        Err(e) => {
                            book.warnings.push(e.to_string());
                            continue;
                        }
                    },
                    None => None,
                };
                let on_failure = match raw.on_failure {
                    Some(filter) => match compile_filter(&filter, &raw.name) {
                        Ok(branch) => Some(branch),
                        Err(e) => {
                            book.warnings.push(e.to_string());
                            continue;
                        }
                    },
                    None => None,
                };

                let is_project_scoped = raw.match_project.is_some();
                let recipe = Recipe {
                    name: raw.name,
                    description: raw.description,
                    command_re,
                    project_component: raw.match_project,
                    is_project_scoped,
                    match_flags: raw.match_flags,
                    exclude_flags: raw.exclude_flags,
                    passthrough_args: raw.passthrough_args,
                    strip_ansi: default_branch.strip_ansi,
                    remove_line_res: default_branch.remove_line_res,
                    keep_line_res: default_branch.keep_line_res,
                    substitutions: default_branch.substitutions,
                    multiline_substitutions: default_branch.multiline_substitutions,
                    remove_blank_lines: default_branch.remove_blank_lines,
                    max_lines: default_branch.max_lines,
                    lines_from: default_branch.lines_from,
                    on_empty: default_branch.on_empty,
                    truncation_hint: default_branch.truncation_hint,
                    json_extract: default_branch.json_extract,
                    json_schema: default_branch.json_schema,
                    ndjson_stream: default_branch.ndjson_stream,
                    stats_extract: default_branch.stats_extract,
                    on_success,
                    on_failure,
                };

                if is_project_scoped {
                    book.project_scoped.push(recipe);
                } else {
                    book.global.push(recipe);
                }
            }
        }

        book
    }

    /// Resolve the first matching recipe for cmd + project, including passthrough directives.
    /// Checks project_scoped first, then global.
    pub fn resolve(&self, cmd: &str, project: &str) -> Option<RecipeMatch<'_>> {
        for recipe in &self.project_scoped {
            if recipe.matches_command(cmd, project) {
                return Some(if recipe.should_passthrough(cmd) {
                    RecipeMatch::Passthrough(recipe)
                } else {
                    RecipeMatch::Apply(recipe)
                });
            }
        }
        for recipe in &self.global {
            if recipe.matches_command(cmd, project) {
                return Some(if recipe.should_passthrough(cmd) {
                    RecipeMatch::Passthrough(recipe)
                } else {
                    RecipeMatch::Apply(recipe)
                });
            }
        }
        None
    }

    /// Find first recipe matching cmd + project and ignore passthrough-only matches.
    pub fn find(&self, cmd: &str, project: &str) -> Option<&Recipe> {
        match self.resolve(cmd, project) {
            Some(RecipeMatch::Apply(recipe)) => Some(recipe),
            _ => None,
        }
    }

    /// List all loaded recipes (project-scoped first, then global)
    pub fn list(&self) -> Vec<&Recipe> {
        let mut all: Vec<&Recipe> = Vec::new();
        all.extend(self.project_scoped.iter());
        all.extend(self.global.iter());
        all
    }

    pub fn is_empty(&self) -> bool {
        self.project_scoped.is_empty() && self.global.is_empty()
    }

    /// Display recipes list, optionally with validation details
    pub fn show(&self, validate: bool) {
        let dir_display = recipes_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| "~/.config/tpf/recipes/".to_string());

        let all = self.list();
        if all.is_empty() && self.warnings.is_empty() {
            println!("No recipes loaded.");
            println!("\nCreate recipes in: {}", dir_display);
            println!("Or generate with:  tpf analyze --ai");
            return;
        }

        if !all.is_empty() {
            println!("Active recipes ({}):\n", all.len());
            for recipe in &all {
                let scope = recipe
                    .project_scope()
                    .map(|p| format!("[{}]", p))
                    .unwrap_or_else(|| "[global]".to_string());
                if validate {
                    println!(
                        "  ok {:30} {:12} {}",
                        recipe.name,
                        scope,
                        recipe.match_command_pattern()
                    );
                } else {
                    println!(
                        "  {:30} {:12} {}",
                        recipe.name,
                        scope,
                        recipe.match_command_pattern()
                    );
                }
            }
        }

        if !self.warnings.is_empty() {
            println!("\nWarnings ({}):", self.warnings.len());
            for w in &self.warnings {
                println!("  !! {}", w);
            }
        }

        if validate && self.warnings.is_empty() && !all.is_empty() {
            println!("\nAll {} recipes valid.", all.len());
        }

        println!("\nRecipes dir: {}", dir_display);
    }
}

struct FilterView<'a> {
    strip_ansi: bool,
    remove_line_res: &'a [Regex],
    keep_line_res: &'a [Regex],
    substitutions: &'a [Substitution],
    multiline_substitutions: &'a [Substitution],
    remove_blank_lines: bool,
    max_lines: Option<usize>,
    lines_from: LinesFrom,
    on_empty: Option<&'a str>,
    truncation_hint: Option<&'a str>,
    json_extract: &'a [String],
    json_schema: bool,
    ndjson_stream: bool,
    stats_extract: Option<StatsExtract>,
}

impl Recipe {
    /// Apply filter pipeline. On any error: return raw output unchanged.
    pub fn apply(&self, output: &str) -> String {
        self.apply_with_exit_code(output, 0)
    }

    pub fn apply_with_context(&self, output: &str, context: &FilterContext) -> String {
        self.apply_with_exit_code(output, context.exit_code)
    }

    pub fn apply_with_exit_code(&self, output: &str, exit_code: i32) -> String {
        match self.try_apply(output, exit_code) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tpf: recipe '{}' filter error: {}", self.name, e);
                output.to_string()
            }
        }
    }

    fn try_apply(&self, output: &str, exit_code: i32) -> Result<String> {
        let filter = self.filter_view(exit_code);
        let mut text = output.to_string();

        // 1. strip_ansi
        if filter.strip_ansi {
            text = strip_ansi(&text);
        }

        // 2. remove_lines — remove lines matching any pattern
        if !filter.remove_line_res.is_empty() {
            let lines: Vec<&str> = text.lines().collect();
            let filtered: Vec<&str> = lines
                .into_iter()
                .filter(|line| !filter.remove_line_res.iter().any(|re| re.is_match(line)))
                .collect();
            text = filtered.join("\n");
        }

        // 3. keep_lines — keep only lines matching at least one pattern
        if !filter.keep_line_res.is_empty() {
            let lines: Vec<&str> = text.lines().collect();
            let filtered: Vec<&str> = lines
                .into_iter()
                .filter(|line| filter.keep_line_res.iter().any(|re| re.is_match(line)))
                .collect();
            text = filtered.join("\n");
        }

        // 4. replace — regex substitution within each line
        if !filter.substitutions.is_empty() {
            let lines: Vec<String> = text
                .lines()
                .map(|line| {
                    let mut result = line.to_string();
                    for sub in filter.substitutions {
                        result = sub
                            .pattern
                            .replace_all(&result, sub.replacement.as_str())
                            .into_owned();
                    }
                    result
                })
                .collect();
            text = lines.join("\n");
        }

        // 5. multiline_replace — regex substitution on the full text (spans \n)
        if !filter.multiline_substitutions.is_empty() {
            for sub in filter.multiline_substitutions {
                text = sub
                    .pattern
                    .replace_all(&text, sub.replacement.as_str())
                    .into_owned();
            }
        }

        // 6. structured transforms — stats and JSON-aware extraction
        if let Some(extractor) = filter.stats_extract {
            text = apply_stats_extract(&text, extractor);
        }
        if !filter.json_extract.is_empty() {
            text = apply_json_extract(&text, filter.json_extract, filter.ndjson_stream)?;
        } else if filter.json_schema {
            text = apply_json_schema(&text, filter.ndjson_stream)?;
        }

        // 7. remove_blank_lines — collapse consecutive blank lines
        if filter.remove_blank_lines {
            let lines: Vec<&str> = text.lines().collect();
            let mut result = Vec::new();
            let mut prev_blank = false;
            for line in lines {
                if line.trim().is_empty() {
                    if !prev_blank {
                        result.push(line);
                    }
                    prev_blank = true;
                } else {
                    result.push(line);
                    prev_blank = false;
                }
            }
            text = result.join("\n");
        }

        // 8. max_lines + lines_from — truncate with count note
        if let Some(max) = filter.max_lines {
            let lines: Vec<&str> = text.lines().collect();
            let total = lines.len();
            if total > max {
                let hint = |shown: usize| {
                    if let Some(tpl) = filter.truncation_hint {
                        format!(
                            "[{}]",
                            tpl.replace("{total_lines}", &total.to_string())
                                .replace("{shown_lines}", &shown.to_string())
                        )
                    } else {
                        format!("[{} total lines, showing first {}]", total, shown)
                    }
                };
                text = match filter.lines_from {
                    LinesFrom::Head => {
                        format!("{}\n{}", lines[..max].join("\n"), hint(max))
                    }
                    LinesFrom::Tail => {
                        let start = total - max;
                        let tag = if filter.truncation_hint.is_some() {
                            hint(max)
                        } else {
                            format!("[{} total lines, showing last {}]", total, max)
                        };
                        format!("{}\n{}", tag, lines[start..].join("\n"))
                    }
                    LinesFrom::Both => {
                        let half = max / 2;
                        let head_count = half;
                        let tail_start = total.saturating_sub(half);
                        if tail_start <= head_count {
                            text
                        } else {
                            let tag = if filter.truncation_hint.is_some() {
                                hint(head_count + half)
                            } else {
                                format!(
                                    "[{} total lines, showing first {} + last {}]",
                                    total, head_count, half
                                )
                            };
                            format!(
                                "{}\n{}\n{}",
                                lines[..head_count].join("\n"),
                                tag,
                                lines[tail_start..].join("\n")
                            )
                        }
                    }
                };
            }
        }

        // 9. on_empty — if result is empty, use this message
        if text.trim().is_empty() {
            let total_lines = output.lines().count();
            text = filter.on_empty.map(ToOwned::to_owned).unwrap_or_else(|| {
                format!("[{} lines filtered by recipe '{}']", total_lines, self.name)
            });
        }

        Ok(text)
    }

    fn filter_view(&self, exit_code: i32) -> FilterView<'_> {
        if exit_code == 0 {
            if let Some(branch) = self.on_success.as_ref() {
                return branch.view();
            }
        } else if let Some(branch) = self.on_failure.as_ref() {
            return branch.view();
        }

        FilterView {
            strip_ansi: self.strip_ansi,
            remove_line_res: &self.remove_line_res,
            keep_line_res: &self.keep_line_res,
            substitutions: &self.substitutions,
            multiline_substitutions: &self.multiline_substitutions,
            remove_blank_lines: self.remove_blank_lines,
            max_lines: self.max_lines,
            lines_from: self.lines_from,
            on_empty: self.on_empty.as_deref(),
            truncation_hint: self.truncation_hint.as_deref(),
            json_extract: &self.json_extract,
            json_schema: self.json_schema,
            ndjson_stream: self.ndjson_stream,
            stats_extract: self.stats_extract,
        }
    }

    pub fn filter_type(&self, exit_code: i32) -> String {
        match self.branch_label(exit_code) {
            "default" => format!("recipe:{}", self.name),
            branch => format!("recipe:{}:{}", self.name, branch),
        }
    }

    pub fn branch_label(&self, exit_code: i32) -> &'static str {
        if exit_code == 0 && self.on_success.is_some() {
            "success"
        } else if exit_code != 0 && self.on_failure.is_some() {
            "failure"
        } else {
            "default"
        }
    }

    fn matches_command(&self, cmd: &str, project_path: &str) -> bool {
        self.command_re.is_match(cmd)
            && self.matches_project(project_path)
            && self.matches_flags(cmd)
            && !self.excludes_flags(cmd)
    }

    fn matches_flags(&self, cmd: &str) -> bool {
        if self.match_flags.is_empty() {
            return true;
        }
        let flags = command_flags(cmd);
        self.match_flags
            .iter()
            .all(|flag| flags.iter().any(|candidate| candidate == flag))
    }

    fn excludes_flags(&self, cmd: &str) -> bool {
        if self.exclude_flags.is_empty() {
            return false;
        }
        let flags = command_flags(cmd);
        self.exclude_flags
            .iter()
            .any(|flag| flags.iter().any(|candidate| candidate == flag))
    }

    fn should_passthrough(&self, cmd: &str) -> bool {
        if self.passthrough_args.is_empty() {
            return false;
        }
        let tokens = command_tokens(cmd);
        self.passthrough_args.iter().any(|arg| {
            tokens.iter().any(|token| {
                token == arg
                    || token
                        .strip_prefix(arg.as_str())
                        .map(|suffix| suffix.starts_with('='))
                        .unwrap_or(false)
            })
        })
    }

    /// Check if project path matches this recipe's project constraint.
    /// Splits path on '/' and checks for exact component match.
    fn matches_project(&self, project_path: &str) -> bool {
        match &self.project_component {
            Some(target) => project_path
                .split('/')
                .any(|component| component == target.as_str()),
            None => true,
        }
    }

    pub fn match_command_pattern(&self) -> &str {
        self.command_re.as_str()
    }

    pub fn project_scope(&self) -> Option<&str> {
        self.project_component.as_deref()
    }
}

impl RecipeBranch {
    fn view(&self) -> FilterView<'_> {
        FilterView {
            strip_ansi: self.strip_ansi,
            remove_line_res: &self.remove_line_res,
            keep_line_res: &self.keep_line_res,
            substitutions: &self.substitutions,
            multiline_substitutions: &self.multiline_substitutions,
            remove_blank_lines: self.remove_blank_lines,
            max_lines: self.max_lines,
            lines_from: self.lines_from,
            on_empty: self.on_empty.as_deref(),
            truncation_hint: self.truncation_hint.as_deref(),
            json_extract: &self.json_extract,
            json_schema: self.json_schema,
            ndjson_stream: self.ndjson_stream,
            stats_extract: self.stats_extract,
        }
    }
}

fn command_tokens(cmd: &str) -> Vec<&str> {
    cmd.split_whitespace().collect()
}

fn command_flags(cmd: &str) -> Vec<String> {
    let mut flags = Vec::new();
    let mut after_double_dash = false;

    for token in command_tokens(cmd) {
        if after_double_dash {
            continue;
        }
        if token == "--" {
            after_double_dash = true;
            continue;
        }
        if let Some(flag) = token.strip_prefix("--") {
            if flag.is_empty() {
                continue;
            }
            let long_flag = token
                .split_once('=')
                .map(|(prefix, _)| prefix.to_string())
                .unwrap_or_else(|| token.to_string());
            flags.push(long_flag);
            continue;
        }
        if token.starts_with('-') && token.len() > 1 {
            if token.len() > 2 && !token.starts_with("--") {
                for short in token[1..].chars() {
                    flags.push(format!("-{}", short));
                }
            } else {
                flags.push(token.to_string());
            }
        }
    }

    flags
}

fn apply_stats_extract(text: &str, extractor: StatsExtract) -> String {
    match extractor {
        StatsExtract::Diff => extract_diff_stats(text),
    }
}

fn extract_diff_stats(text: &str) -> String {
    let mut files = 0usize;
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut hunks = 0usize;

    for line in text.lines() {
        if line.starts_with("diff --git ") {
            files += 1;
        } else if line.starts_with("@@") {
            hunks += 1;
        } else if line.starts_with("+++ ") || line.starts_with("--- ") {
            continue;
        } else if line.starts_with('+') {
            additions += 1;
        } else if line.starts_with('-') {
            deletions += 1;
        }
    }

    if files == 0 && additions == 0 && deletions == 0 && hunks == 0 {
        return text.to_string();
    }

    let mut parts = Vec::new();
    if files > 0 {
        parts.push(format!("{} files changed", files));
    }
    parts.push(format!("+{}/-{}", additions, deletions));
    if hunks > 0 {
        parts.push(format!("{} hunks", hunks));
    }
    parts.join(", ")
}

fn apply_json_extract(text: &str, paths: &[String], ndjson_stream: bool) -> Result<String> {
    let parsed = parse_jsonish(text, ndjson_stream)?;
    let extracted = match parsed {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| extract_paths(item, paths))
                .filter(|value| !is_empty_json_value(value))
                .collect(),
        ),
        value => extract_paths(&value, paths),
    };
    Ok(serde_json::to_string_pretty(&extracted)?)
}

fn apply_json_schema(text: &str, ndjson_stream: bool) -> Result<String> {
    let parsed = parse_jsonish(text, ndjson_stream)?;
    let schema = schema_for_value(&parsed);
    Ok(serde_json::to_string_pretty(&schema)?)
}

fn parse_jsonish(text: &str, force_ndjson: bool) -> Result<Value> {
    if force_ndjson {
        return parse_ndjson(text);
    }

    let trimmed = text.trim();
    if trimmed.is_empty() {
        anyhow::bail!("empty JSON input");
    }

    if let Ok(value) = serde_json::from_str(trimmed) {
        return Ok(value);
    }

    parse_ndjson(trimmed)
}

fn parse_ndjson(text: &str) -> Result<Value> {
    let mut items = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        items.push(serde_json::from_str(line).with_context(|| "invalid NDJSON line")?);
    }
    if items.is_empty() {
        anyhow::bail!("empty NDJSON input");
    }
    Ok(Value::Array(items))
}

fn extract_paths(value: &Value, paths: &[String]) -> Value {
    if paths.len() == 1 {
        return extract_path(value, &paths[0])
            .cloned()
            .unwrap_or(Value::Null);
    }

    let mut object = Map::new();
    for path in paths {
        if let Some(extracted) = extract_path(value, path).cloned() {
            object.insert(path.clone(), extracted);
        }
    }
    Value::Object(object)
}

fn extract_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        if segment.is_empty() {
            return None;
        }
        current = match current {
            Value::Object(map) => map.get(segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn schema_for_value(value: &Value) -> Value {
    match value {
        Value::Null => Value::String("null".to_string()),
        Value::Bool(_) => Value::String("boolean".to_string()),
        Value::Number(_) => Value::String("number".to_string()),
        Value::String(_) => Value::String("string".to_string()),
        Value::Array(items) => {
            if items.is_empty() {
                Value::Array(vec![Value::String("unknown".to_string())])
            } else {
                let merged = items
                    .iter()
                    .map(schema_for_value)
                    .reduce(merge_schema_values)
                    .unwrap_or_else(|| Value::String("unknown".to_string()));
                Value::Array(vec![merged])
            }
        }
        Value::Object(map) => {
            let mut schema = Map::new();
            for (key, value) in map {
                schema.insert(key.clone(), schema_for_value(value));
            }
            Value::Object(schema)
        }
    }
}

fn merge_schema_values(left: Value, right: Value) -> Value {
    match (left, right) {
        (Value::Object(mut left), Value::Object(right)) => {
            for (key, value) in right {
                match left.remove(&key) {
                    Some(existing) => {
                        left.insert(key, merge_schema_values(existing, value));
                    }
                    None => {
                        left.insert(key, value);
                    }
                }
            }
            Value::Object(left)
        }
        (Value::Array(mut left), Value::Array(right)) => {
            if left.is_empty() {
                return Value::Array(right);
            }
            if right.is_empty() {
                return Value::Array(left);
            }
            let merged = merge_schema_values(left.remove(0), right.into_iter().next().unwrap());
            Value::Array(vec![merged])
        }
        (left, right) if left == right => left,
        (left, right) => Value::Array(vec![left, right]),
    }
}

fn is_empty_json_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_recipe(
        name: &str,
        match_cmd: &str,
        match_proj: Option<&str>,
        strip: bool,
        remove: &[&str],
        keep: &[&str],
        remove_blanks: bool,
        max: Option<usize>,
    ) -> Recipe {
        Recipe {
            name: name.to_string(),
            description: String::new(),
            command_re: Regex::new(match_cmd).expect("valid test regex"),
            project_component: match_proj.map(|s| s.to_string()),
            is_project_scoped: match_proj.is_some(),
            match_flags: Vec::new(),
            exclude_flags: Vec::new(),
            passthrough_args: Vec::new(),
            strip_ansi: strip,
            remove_line_res: remove
                .iter()
                .map(|p| Regex::new(p).expect("valid test regex"))
                .collect(),
            keep_line_res: keep
                .iter()
                .map(|p| Regex::new(p).expect("valid test regex"))
                .collect(),
            substitutions: Vec::new(),
            multiline_substitutions: Vec::new(),
            remove_blank_lines: remove_blanks,
            max_lines: max,
            lines_from: LinesFrom::Head,
            on_empty: None,
            truncation_hint: None,
            json_extract: Vec::new(),
            json_schema: false,
            ndjson_stream: false,
            stats_extract: None,
            on_success: None,
            on_failure: None,
        }
    }

    fn make_recipe_with_replace(name: &str, replace: &[(&str, &str)]) -> Recipe {
        let mut r = make_recipe(name, ".", None, false, &[], &[], false, None);
        r.substitutions = replace
            .iter()
            .map(|(p, rep)| Substitution {
                pattern: Regex::new(p).expect("valid test regex"),
                replacement: rep.to_string(),
            })
            .collect();
        r
    }

    #[test]
    fn test_matches_project_exact_component() {
        let recipe = make_recipe(
            "test",
            ".",
            Some("my-project"),
            false,
            &[],
            &[],
            false,
            None,
        );
        assert!(recipe.matches_project("/home/user/my-project"));
        assert!(recipe.matches_project("/home/user/my-project/subdir"));
        assert!(recipe.matches_project("/projects/my-project/src"));
        assert!(!recipe.matches_project("/home/user/my-project-archive"));
        assert!(!recipe.matches_project("/home/user/not-my-project"));
        assert!(!recipe.matches_project("/home/user/something"));
    }

    #[test]
    fn test_matches_project_none_matches_all() {
        let recipe = make_recipe("test", ".", None, false, &[], &[], false, None);
        assert!(recipe.matches_project("/any/path"));
        assert!(recipe.matches_project(""));
    }

    #[test]
    fn test_apply_strip_ansi() {
        let recipe = make_recipe("test", ".", None, true, &[], &[], false, None);
        let input = "\x1b[31mred text\x1b[0m\nnormal text";
        let result = recipe.apply(input);
        assert!(!result.contains("\x1b["));
        assert!(result.contains("red text"));
        assert!(result.contains("normal text"));
    }

    #[test]
    fn test_apply_remove_lines() {
        let recipe = make_recipe(
            "test",
            ".",
            None,
            false,
            &["healthcheck", "GET /health"],
            &[],
            false,
            None,
        );
        let input =
            "container started\nhealthcheck passed\nGET /health 200\nerror: connection refused";
        let result = recipe.apply(input);
        assert!(result.contains("container started"));
        assert!(!result.contains("healthcheck"));
        assert!(!result.contains("GET /health"));
        assert!(result.contains("error: connection refused"));
    }

    #[test]
    fn test_apply_keep_lines() {
        let recipe = make_recipe(
            "test",
            ".",
            None,
            false,
            &[],
            &["error", "warning", "CONTAINER"],
            false,
            None,
        );
        let input =
            "info: starting\nwarning: low memory\ninfo: running\nerror: crash\nCONTAINER ID";
        let result = recipe.apply(input);
        assert!(!result.contains("info: starting"));
        assert!(result.contains("warning: low memory"));
        assert!(!result.contains("info: running"));
        assert!(result.contains("error: crash"));
        assert!(result.contains("CONTAINER ID"));
    }

    #[test]
    fn test_apply_remove_then_keep() {
        let recipe = make_recipe(
            "test",
            ".",
            None,
            false,
            &["^\\s*$"],
            &["error"],
            false,
            None,
        );
        let input = "info: ok\n\nerror: bad\n\nwarning: hmm";
        let result = recipe.apply(input);
        assert_eq!(result.trim(), "error: bad");
    }

    #[test]
    fn test_apply_remove_blank_lines() {
        let recipe = make_recipe("test", ".", None, false, &[], &[], true, None);
        let input = "line1\n\n\nline2\n\nline3";
        let result = recipe.apply(input);
        assert_eq!(result, "line1\n\nline2\n\nline3");
    }

    #[test]
    fn test_apply_max_lines() {
        let recipe = make_recipe("test", ".", None, false, &[], &[], false, Some(3));
        let input = "line1\nline2\nline3\nline4\nline5";
        let result = recipe.apply(input);
        assert!(result.contains("line1"));
        assert!(result.contains("line3"));
        assert!(!result.contains("line4"));
        assert!(result.contains("[5 total lines, showing first 3]"));
    }

    #[test]
    fn test_apply_on_empty_default() {
        let recipe = make_recipe("test-filter", ".", None, false, &[".*"], &[], false, None);
        let input = "line1\nline2\nline3";
        let result = recipe.apply(input);
        assert!(result.contains("3 lines filtered by recipe 'test-filter'"));
    }

    #[test]
    fn test_apply_on_empty_custom() {
        let mut recipe = make_recipe("test", ".", None, false, &[".*"], &[], false, None);
        recipe.on_empty = Some("No output remaining".to_string());
        let result = recipe.apply("line1\nline2");
        assert_eq!(result, "No output remaining");
    }

    #[test]
    fn test_apply_full_pipeline() {
        let recipe = make_recipe(
            "docker-logs",
            ".",
            None,
            true,
            &["healthcheck", "GET /health"],
            &[],
            true,
            Some(5),
        );
        let mut lines = vec!["\x1b[32m2024-01-01 container started\x1b[0m".to_string()];
        lines.push("healthcheck passed".to_string());
        lines.push(String::new());
        lines.push(String::new());
        lines.push("GET /health 200".to_string());
        for i in 0..8 {
            lines.push(format!("info: event {}", i));
        }
        let input = lines.join("\n");
        let result = recipe.apply(&input);
        assert!(!result.contains("\x1b["));
        assert!(!result.contains("healthcheck"));
        assert!(!result.contains("GET /health"));
        assert!(result.contains("showing first 5"));
    }

    #[test]
    fn test_apply_passthrough() {
        let recipe = make_recipe("test", ".", None, false, &[], &[], false, None);
        let input = "hello world";
        assert_eq!(recipe.apply(input), "hello world");
    }

    #[test]
    fn test_find_project_scoped_first() {
        let book = RecipeBook {
            project_scoped: vec![make_recipe(
                "proj-specific",
                "ssh",
                Some("myproj"),
                false,
                &[],
                &[],
                false,
                None,
            )],
            global: vec![make_recipe(
                "global-ssh",
                "ssh",
                None,
                false,
                &[],
                &[],
                false,
                None,
            )],
            warnings: Vec::new(),
        };
        let found = book.find("ssh server", "/home/user/myproj");
        assert_eq!(found.unwrap().name, "proj-specific");
    }

    #[test]
    fn test_find_falls_through_to_global() {
        let book = RecipeBook {
            project_scoped: vec![make_recipe(
                "proj-specific",
                "ssh",
                Some("myproj"),
                false,
                &[],
                &[],
                false,
                None,
            )],
            global: vec![make_recipe(
                "global-ssh",
                "ssh",
                None,
                false,
                &[],
                &[],
                false,
                None,
            )],
            warnings: Vec::new(),
        };
        let found = book.find("ssh server", "/home/user/otherproj");
        assert_eq!(found.unwrap().name, "global-ssh");
    }

    #[test]
    fn test_find_no_match() {
        let book = RecipeBook {
            project_scoped: Vec::new(),
            global: vec![make_recipe(
                "git-only",
                "^git",
                None,
                false,
                &[],
                &[],
                false,
                None,
            )],
            warnings: Vec::new(),
        };
        assert!(book.find("ssh server", "/any").is_none());
    }

    #[test]
    fn test_load_empty() {
        let book = RecipeBook::load();
        // Can't guarantee empty (user may have recipes), just test it doesn't crash
        let _ = book.list();
    }

    #[test]
    fn test_parse_recipe_toml() {
        let content = r#"
schema_version = 1

[[recipes]]
name = "docker-logs"
description = "Filter docker log noise"
match_command = "^ssh\\s+deploy-server.*docker\\s+logs"
match_project = "my-project"

[recipes.filter]
strip_ansi = true
remove_lines = ["healthcheck", "GET /health", "^\\s*$"]
remove_blank_lines = true
max_lines = 80

[[recipes]]
name = "docker-ps"
match_command = "^ssh\\s+deploy-server.*docker\\s+ps"
match_project = "my-project"

[recipes.filter]
strip_ansi = true
remove_blank_lines = true
max_lines = 20
"#;
        let recipe_file: RecipeFile = toml::from_str(content).expect("parse TOML");
        assert_eq!(recipe_file.recipes.len(), 2);
        assert_eq!(recipe_file.recipes[0].name, "docker-logs");
        assert_eq!(
            recipe_file.recipes[0].match_project,
            Some("my-project".to_string())
        );
        assert_eq!(
            recipe_file.recipes[0]
                .filter
                .as_ref()
                .expect("filter should exist")
                .remove_lines
                .len(),
            3
        );
        assert_eq!(recipe_file.recipes[1].name, "docker-ps");
    }

    #[test]
    fn test_disabled_recipe_skipped() {
        let content = r#"
schema_version = 1

[[recipes]]
name = "disabled-one"
match_command = ".*"
disabled = true

[recipes.filter]
strip_ansi = true
"#;
        let recipe_file: RecipeFile = toml::from_str(content).expect("parse TOML");
        assert!(recipe_file.recipes[0].disabled);
    }

    #[test]
    fn test_token_savings() {
        let recipe = make_recipe(
            "docker-logs",
            ".",
            None,
            true,
            &["healthcheck", "GET /health", "level.*:.*log"],
            &[],
            true,
            Some(80),
        );
        let mut lines = Vec::new();
        for i in 0..200 {
            if i % 3 == 0 {
                lines.push("GET /health 200 OK".to_string());
            } else if i % 5 == 0 {
                lines.push("healthcheck passed".to_string());
            } else if i % 7 == 0 {
                lines.push(format!("level:log routine check {}", i));
            } else {
                lines.push(format!("2024-01-01 app: request {} processed", i));
            }
        }
        let input = lines.join("\n");
        let output = recipe.apply(&input);
        let input_tokens = crate::utils::estimate_tokens(&input);
        let output_tokens = crate::utils::estimate_tokens(&output);
        let savings = if input_tokens > 0 {
            ((input_tokens - output_tokens) as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };
        assert!(
            savings >= 30.0,
            "recipe savings too low: {:.1}% (expected >= 30%)",
            savings
        );
    }

    #[test]
    fn test_replace_strip_prefix() {
        let recipe = make_recipe_with_replace("strip-container", &[(r"^\S+\s+\|\s+", "")]);
        let input = "app-1  | some log message\nworker-2  | another message";
        let result = recipe.apply(input);
        assert_eq!(result, "some log message\nanother message");
    }

    #[test]
    fn test_replace_extract_json_message() {
        let recipe = make_recipe_with_replace(
            "json-extract",
            &[
                (r"^\S+\s+\|\s+", ""),                    // strip container prefix
                (r#"^\{"message":"([^"]+)".*\}$"#, "$1"), // extract message field
            ],
        );
        let input = r#"app-1  | {"message":"[SyncService] op=sync status=success","payload":{},"level":"log"}"#;
        let result = recipe.apply(input);
        assert_eq!(result, "[SyncService] op=sync status=success");
    }

    #[test]
    fn test_replace_with_capture_groups() {
        let recipe = make_recipe_with_replace(
            "reformat",
            &[(r"(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}:\d{2})\.\d+Z", "$1 $2")],
        );
        let input = "2024-01-15T14:32:05.123456Z event happened";
        let result = recipe.apply(input);
        assert_eq!(result, "2024-01-15 14:32:05 event happened");
    }

    #[test]
    fn test_replace_delete_pattern() {
        // Empty replacement = delete the match
        let recipe = make_recipe_with_replace("strip-noise", &[(r#","payload":\{[^}]*\}"#, "")]);
        let input = r#"{"message":"hello","payload":{"x":1},"level":"log"}"#;
        let result = recipe.apply(input);
        assert_eq!(result, r#"{"message":"hello","level":"log"}"#);
    }

    #[test]
    fn test_replace_combined_with_line_filters() {
        // remove_lines filters lines, then replace transforms what's left
        let mut recipe = make_recipe(
            "combined",
            ".",
            None,
            false,
            &["healthcheck"],
            &[],
            false,
            None,
        );
        recipe.substitutions = vec![Substitution {
            pattern: Regex::new(r"^\S+\s+\|\s+").expect("valid"),
            replacement: String::new(),
        }];
        let input = "app-1  | healthcheck ok\napp-1  | error: connection refused\napp-1  | request processed";
        let result = recipe.apply(input);
        assert!(!result.contains("healthcheck"));
        assert!(!result.contains("app-1"));
        assert!(result.contains("error: connection refused"));
        assert!(result.contains("request processed"));
    }

    #[test]
    fn test_replace_toml_parse() {
        let content = r#"
schema_version = 1

[[recipes]]
name = "json-logs"
match_command = "^ssh"

[recipes.filter]
strip_ansi = true
replace = [
  { pattern = "^\\S+\\s+\\|\\s+", replacement = "" },
  { pattern = "^\\{\"message\":\"([^\"]+)\".*\\}$", replacement = "$1" },
]
remove_blank_lines = true
"#;
        let recipe_file: RecipeFile = toml::from_str(content).expect("parse TOML");
        assert_eq!(
            recipe_file.recipes[0]
                .filter
                .as_ref()
                .expect("filter should exist")
                .replace
                .len(),
            2
        );
        assert_eq!(
            recipe_file.recipes[0]
                .filter
                .as_ref()
                .expect("filter should exist")
                .replace[0]
                .replacement,
            ""
        );
        assert_eq!(
            recipe_file.recipes[0]
                .filter
                .as_ref()
                .expect("filter should exist")
                .replace[1]
                .replacement,
            "$1"
        );
    }

    #[test]
    fn test_apply_max_lines_tail() {
        let mut recipe = make_recipe("test", ".", None, false, &[], &[], false, Some(3));
        recipe.lines_from = LinesFrom::Tail;
        let input = "line1\nline2\nline3\nline4\nline5";
        let result = recipe.apply(input);
        assert!(!result.contains("line1"));
        assert!(!result.contains("line2"));
        assert!(result.contains("line3"));
        assert!(result.contains("line5"));
        assert!(result.contains("[5 total lines, showing last 3]"));
    }

    #[test]
    fn test_apply_max_lines_both() {
        let mut recipe = make_recipe("test", ".", None, false, &[], &[], false, Some(4));
        recipe.lines_from = LinesFrom::Both;
        let input = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10";
        let result = recipe.apply(input);
        // max_lines=4, half=2: first 2 + last 2
        assert!(result.contains("line1"));
        assert!(result.contains("line2"));
        assert!(!result.contains("line3"));
        assert!(!result.contains("line8"));
        assert!(result.contains("line9"));
        assert!(result.contains("line10"));
        assert!(result.contains("[10 total lines, showing first 2 + last 2]"));
    }

    #[test]
    fn test_apply_max_lines_both_no_truncation() {
        let mut recipe = make_recipe("test", ".", None, false, &[], &[], false, Some(10));
        recipe.lines_from = LinesFrom::Both;
        let input = "line1\nline2\nline3";
        let result = recipe.apply(input);
        // 3 lines < max 10: no truncation
        assert_eq!(result, input);
    }

    #[test]
    fn test_apply_max_lines_tail_no_truncation() {
        let mut recipe = make_recipe("test", ".", None, false, &[], &[], false, Some(10));
        recipe.lines_from = LinesFrom::Tail;
        let input = "line1\nline2\nline3";
        let result = recipe.apply(input);
        assert_eq!(result, input);
    }

    #[test]
    fn test_lines_from_parse() {
        assert_eq!(LinesFrom::parse(None), LinesFrom::Head);
        assert_eq!(LinesFrom::parse(Some("head")), LinesFrom::Head);
        assert_eq!(LinesFrom::parse(Some("tail")), LinesFrom::Tail);
        assert_eq!(LinesFrom::parse(Some("Tail")), LinesFrom::Tail);
        assert_eq!(LinesFrom::parse(Some("both")), LinesFrom::Both);
        assert_eq!(LinesFrom::parse(Some("BOTH")), LinesFrom::Both);
        assert_eq!(LinesFrom::parse(Some("unknown")), LinesFrom::Head);
    }

    #[test]
    fn test_parse_recipe_toml_with_lines_from() {
        let content = r#"
schema_version = 1

[[recipes]]
name = "docker-logs-tail"
match_command = "docker logs"

[recipes.filter]
max_lines = 100
lines_from = "tail"
"#;
        let recipe_file: RecipeFile = toml::from_str(content).expect("parse TOML");
        assert_eq!(
            recipe_file.recipes[0]
                .filter
                .as_ref()
                .expect("filter should exist")
                .max_lines,
            Some(100)
        );
        assert_eq!(
            recipe_file.recipes[0]
                .filter
                .as_ref()
                .expect("filter should exist")
                .lines_from
                .as_deref(),
            Some("tail")
        );
    }

    #[test]
    fn test_parse_recipe_toml_without_lines_from() {
        // Backward compatibility: no lines_from → defaults to head
        let content = r#"
schema_version = 1

[[recipes]]
name = "old-style"
match_command = ".*"

[recipes.filter]
max_lines = 50
"#;
        let recipe_file: RecipeFile = toml::from_str(content).expect("parse TOML");
        assert_eq!(
            recipe_file.recipes[0]
                .filter
                .as_ref()
                .expect("filter should exist")
                .lines_from,
            None
        );
    }

    fn make_recipe_with_multiline_replace(name: &str, replace: &[(&str, &str)]) -> Recipe {
        let mut r = make_recipe(name, ".", None, false, &[], &[], false, None);
        r.multiline_substitutions = replace
            .iter()
            .map(|(p, rep)| Substitution {
                pattern: Regex::new(&format!("(?s){}", p)).expect("valid test regex"),
                replacement: rep.to_string(),
            })
            .collect();
        r
    }

    #[test]
    fn test_multiline_replace_block_comment() {
        let recipe = make_recipe_with_multiline_replace("test", &[(r"/\*.*?\*/", "")]);
        let input = "code before\n/**\n * JSDoc comment\n * @param x number\n */\ncode after";
        let result = recipe.apply(input);
        assert!(result.contains("code before"));
        assert!(result.contains("code after"));
        assert!(!result.contains("JSDoc"));
        assert!(!result.contains("@param"));
    }

    #[test]
    fn test_multiline_replace_svg() {
        let recipe = make_recipe_with_multiline_replace(
            "test",
            &[(r"<svg[^>]*>.*?</svg>", "<svg><OMITTED/></svg>")],
        );
        let input = "const icon = (\n<svg viewBox=\"0 0 24 24\">\n<path d=\"M12 2C6.48\"/>\n<circle cx=\"12\" cy=\"12\" r=\"10\"/>\n</svg>\n);";
        let result = recipe.apply(input);
        assert!(result.contains("<svg><OMITTED/></svg>"));
        assert!(!result.contains("path"));
        assert!(!result.contains("circle"));
    }

    #[test]
    fn test_multiline_replace_python_docstring() {
        let recipe = make_recipe_with_multiline_replace(
            "test",
            &[(r#""{3}.*?"{3}"#, ""), (r"'{3}.*?'{3}", "")],
        );
        let input = "def hello():\n    \"\"\"This is a\n    multiline docstring\n    with details.\"\"\"\n    return 42";
        let result = recipe.apply(input);
        assert!(result.contains("def hello():"));
        assert!(result.contains("return 42"));
        assert!(!result.contains("multiline docstring"));
    }

    #[test]
    fn test_multiline_replace_ts_interface() {
        let recipe = make_recipe_with_multiline_replace(
            "test",
            &[(r"(interface\s+\w+[^{]*)\{.*?\}", "$1{<TYPES>}")],
        );
        let input =
            "interface User {\n  name: string;\n  age: number;\n  email: string;\n}\n\nconst x = 1;";
        let result = recipe.apply(input);
        assert!(result.contains("interface User {<TYPES>}"));
        assert!(result.contains("const x = 1"));
        assert!(!result.contains("name: string"));
    }

    #[test]
    fn test_multiline_replace_composes_with_per_line() {
        // Per-line replace runs first, then multiline
        let mut recipe = make_recipe_with_multiline_replace("test", &[(r"/\*.*?\*/", "")]);
        recipe.substitutions = vec![Substitution {
            pattern: Regex::new(r"^\s*//[^/].*$").expect("valid"),
            replacement: String::new(),
        }];
        let input = "// single comment\ncode\n/* block\ncomment */\nmore code";
        let result = recipe.apply(input);
        assert!(!result.contains("single comment"));
        assert!(!result.contains("block"));
        assert!(result.contains("code"));
        assert!(result.contains("more code"));
    }

    #[test]
    fn test_multiline_replace_no_match_passthrough() {
        let recipe = make_recipe_with_multiline_replace("test", &[(r"<svg>.*?</svg>", "")]);
        let input = "no svg here\njust code";
        let result = recipe.apply(input);
        assert_eq!(result, input);
    }

    #[test]
    fn test_multiline_replace_toml_parse() {
        let content = r#"
schema_version = 1

[[recipes]]
name = "code-compress"
match_command = "^read-code"

[recipes.filter]
strip_ansi = true
multiline_replace = [
  { pattern = "/\\*\\*.*?\\*/", replacement = "" },
  { pattern = "<svg[^>]*>.*?</svg>", replacement = "<svg><OMITTED/></svg>" },
]
"#;
        let recipe_file: RecipeFile = toml::from_str(content).expect("parse TOML");
        let filter = recipe_file.recipes[0]
            .filter
            .as_ref()
            .expect("filter should exist");
        assert_eq!(filter.multiline_replace.len(), 2);
        assert_eq!(filter.multiline_replace[0].replacement, "");
        assert_eq!(
            filter.multiline_replace[1].replacement,
            "<svg><OMITTED/></svg>"
        );
    }

    #[test]
    fn test_replace_token_savings_json() {
        let recipe = make_recipe_with_replace(
            "json-strip",
            &[
                (r"^\S+\s+\|\s+", ""),
                (r#"^\{"message":"([^"]+)".*\}$"#, "$1"),
            ],
        );
        let mut lines = Vec::new();
        for i in 0..50 {
            lines.push(format!(
                r#"app-1  | {{"message":"[Service] op=request_{} status=ok duration={}ms","payload":{{"data":"x"}},"level":"log"}}"#,
                i, i * 10
            ));
        }
        let input = lines.join("\n");
        let output = recipe.apply(&input);
        let input_tokens = crate::utils::estimate_tokens(&input);
        let output_tokens = crate::utils::estimate_tokens(&output);
        let savings = if input_tokens > 0 {
            ((input_tokens - output_tokens) as f64 / input_tokens as f64) * 100.0
        } else {
            0.0
        };
        assert!(
            savings >= 50.0,
            "JSON replace savings too low: {:.1}% (expected >= 50%)",
            savings
        );
    }

    #[test]
    fn test_apply_with_exit_code_uses_failure_branch() {
        let mut recipe = make_recipe(
            "branching",
            "^cargo test",
            None,
            false,
            &[],
            &[],
            false,
            None,
        );
        recipe.on_failure = Some(
            compile_filter(
                &RawFilter {
                    keep_lines: vec!["error".to_string(), "failed".to_string()],
                    ..RawFilter::default()
                },
                "branching",
            )
            .expect("compile failure branch"),
        );

        let output = recipe.apply_with_exit_code("ok line\nerror: boom\nfailed test foo", 1);
        assert!(!output.contains("ok line"));
        assert!(output.contains("error: boom"));
        assert!(output.contains("failed test foo"));
        assert_eq!(recipe.filter_type(1), "recipe:branching:failure");
    }

    #[test]
    fn test_resolve_honors_match_flags_and_passthrough_args() {
        let mut recipe = make_recipe(
            "git-status",
            "^git status",
            None,
            false,
            &[],
            &[],
            false,
            None,
        );
        recipe.match_flags = vec!["--porcelain".to_string()];
        recipe.passthrough_args = vec!["--raw".to_string()];
        let book = RecipeBook {
            project_scoped: Vec::new(),
            global: vec![recipe],
            warnings: Vec::new(),
        };

        assert!(matches!(
            book.resolve("git status --porcelain", "/any"),
            Some(RecipeMatch::Apply(_))
        ));
        assert!(matches!(
            book.resolve("git status --porcelain --raw", "/any"),
            Some(RecipeMatch::Passthrough(_))
        ));
        assert!(book.resolve("git status", "/any").is_none());
    }

    #[test]
    fn test_resolve_honors_excluded_flags() {
        let mut recipe = make_recipe("git-log", "^git log", None, false, &[], &[], false, None);
        recipe.exclude_flags = vec!["--oneline".to_string()];
        let book = RecipeBook {
            project_scoped: Vec::new(),
            global: vec![recipe],
            warnings: Vec::new(),
        };

        assert!(matches!(
            book.resolve("git log --stat", "/any"),
            Some(RecipeMatch::Apply(_))
        ));
        assert!(book.resolve("git log --oneline", "/any").is_none());
    }

    #[test]
    fn test_apply_json_extract_from_ndjson() {
        let mut recipe = make_recipe("json-extract", "^jq", None, false, &[], &[], false, None);
        recipe.json_extract = vec!["message".to_string()];
        recipe.ndjson_stream = true;

        let input = r#"{"message":"first","level":"info"}
{"message":"second","level":"error"}"#;
        let output = recipe.apply(input);

        assert!(output.contains("\"first\""));
        assert!(output.contains("\"second\""));
        assert!(!output.contains("\"level\""));
    }

    #[test]
    fn test_apply_json_schema_merges_array_objects() {
        let mut recipe = make_recipe("json-schema", "^jq", None, false, &[], &[], false, None);
        recipe.json_schema = true;

        let input = r#"[{"message":"ok","code":200},{"message":"bad","retry":true}]"#;
        let output = recipe.apply(input);

        assert!(output.contains("\"message\": \"string\""));
        assert!(output.contains("\"code\": \"number\""));
        assert!(output.contains("\"retry\": \"boolean\""));
    }

    #[test]
    fn test_apply_stats_extract_diff() {
        let mut recipe = make_recipe(
            "diff-stats",
            "^git diff",
            None,
            false,
            &[],
            &[],
            false,
            None,
        );
        recipe.stats_extract = Some(StatsExtract::Diff);

        let input = r#"diff --git a/src/main.rs b/src/main.rs
@@ -1,2 +1,3 @@
-old line
+new line
+another line
diff --git a/src/lib.rs b/src/lib.rs
@@ -10,1 +10,0 @@
-removed line"#;
        let output = recipe.apply(input);

        assert_eq!(output, "2 files changed, +2/-2, 2 hunks");
    }
}
