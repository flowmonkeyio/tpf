use anyhow::Result;

use crate::config::Config;
use crate::registry;

pub fn run(cmd: &str) -> Result<()> {
    let config = Config::load()?;
    let excluded = &config.hooks.exclude_commands;

    match registry::rewrite_command(cmd, excluded) {
        Some(rewritten) => {
            print!("{}", rewritten);
            Ok(())
        }
        None => {
            std::process::exit(1);
        }
    }
}
