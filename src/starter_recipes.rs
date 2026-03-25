//! Default starter recipes — written to `~/.config/tpf/recipes/` on first `tpf init`.

pub const STARTER_RECIPE: &str = r#"# TPF starter recipes — customize or delete as needed.
# Generate project-specific recipes with: tpf analyze --ai
# Full docs: tpf guide

schema_version = 1

[[recipes]]
name = "git-log-compact"
description = "Truncate git log to essentials"
match_command = "^git log"
[recipes.filter]
strip_ansi = true
remove_lines = ["^\\s*\\(use \"git"]
max_lines = 50
lines_from = "head"

[[recipes]]
name = "git-diff-compact"
description = "Truncate large diffs"
match_command = "^git (diff|show)"
[recipes.filter]
strip_ansi = true
max_lines = 80
lines_from = "both"

[[recipes]]
name = "test-summary"
description = "Strip compile noise from test output"
match_command = "^(cargo test|go test|jest|pytest|npm test|yarn test)"
[recipes.filter]
strip_ansi = true
remove_lines = ["^\\s+Compiling", "^\\s+Downloading", "^\\s+Running", "^\\s+Finished"]
remove_blank_lines = true
max_lines = 100
lines_from = "tail"
on_empty = "(all tests passed, no output after filtering)"

[[recipes]]
name = "rg-truncate"
description = "Cap ripgrep output for large searches"
match_command = "^rg\\s"
[recipes.filter]
max_lines = 200
lines_from = "head"
"#;
