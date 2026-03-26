//! The `tpf rewrite` command — adapter protocol for LLM hook scripts.
//!
//! Prints the rewritten command to stdout and exits 0, or exits 1 if the command
//! should pass through unchanged. Hook scripts use `|| exit 0` to handle the
//! exit-1 case gracefully.

use anyhow::Result;

use crate::config::Config;
use super::registry;

/// Rewrite a command for hook adapters. Prints rewritten command or exits 1.
pub fn run(cmd: &str) -> Result<()> {
    let config = Config::load()?;
    let excluded = &config.hooks.exclude_commands;
    let tpf_bin = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(String::from))
        .unwrap_or_else(|| "tpf".to_string());

    match registry::rewrite_command_with_bin(cmd, excluded, &tpf_bin) {
        Some(rewritten) => {
            print!("{}", rewritten);
            Ok(())
        }
        None => {
            std::process::exit(1);
        }
    }
}
