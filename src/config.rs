use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::PathBuf;

fn default_true() -> bool {
    true
}
fn default_history_days() -> u32 {
    90
}
fn default_tee_mode() -> String {
    "failures".to_string()
}
fn default_max_files() -> usize {
    20
}
fn default_max_file_size() -> usize {
    1_048_576
}
fn default_min_size() -> usize {
    500
}

#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub tracking: TrackingConfig,
    #[serde(default)]
    pub tee: TeeConfig,
    #[serde(default)]
    pub hooks: HooksConfig,
}

#[derive(Debug, Deserialize)]
pub struct TrackingConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_history_days")]
    pub history_days: u32,
    #[serde(default)]
    pub database_path: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
pub struct TeeConfig {
    #[serde(default = "default_tee_mode")]
    pub mode: String,
    #[serde(default = "default_max_files")]
    pub max_files: usize,
    #[serde(default = "default_max_file_size")]
    pub max_file_size: usize,
    #[serde(default = "default_min_size")]
    pub min_size: usize,
}

#[derive(Debug, Deserialize)]
pub struct HooksConfig {
    #[serde(default)]
    pub exclude_commands: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tracking: TrackingConfig::default(),
            tee: TeeConfig::default(),
            hooks: HooksConfig::default(),
        }
    }
}

impl Default for TrackingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            history_days: 90,
            database_path: None,
        }
    }
}

impl Default for TeeConfig {
    fn default() -> Self {
        Self {
            mode: "failures".to_string(),
            max_files: 20,
            max_file_size: 1_048_576,
            min_size: 500,
        }
    }
}

impl Default for HooksConfig {
    fn default() -> Self {
        Self {
            exclude_commands: Vec::new(),
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        let config_path = match Self::config_path() {
            Some(p) => p,
            None => return Ok(Config::default()),
        };
        if config_path.exists() {
            let content = std::fs::read_to_string(&config_path)
                .with_context(|| format!("Failed to read config: {}", config_path.display()))?;
            let config: Config = toml::from_str(&content)
                .with_context(|| format!("Failed to parse config: {}", config_path.display()))?;
            Ok(config)
        } else {
            Ok(Config::default())
        }
    }

    pub fn resolve_db_path(&self) -> PathBuf {
        // Priority: TPF_DB_PATH env > config > default
        if let Ok(env_path) = std::env::var("TPF_DB_PATH") {
            return PathBuf::from(env_path);
        }
        if let Some(ref db_path) = self.tracking.database_path {
            return db_path.clone();
        }
        Self::default_db_path()
    }

    fn config_path() -> Option<PathBuf> {
        Some(dirs::home_dir()?.join(".config/tpf/config.toml"))
    }

    fn default_db_path() -> PathBuf {
        dirs::home_dir()
            .map(|h| h.join(".local/share/tpf/tracking.db"))
            .unwrap_or_else(|| PathBuf::from("/tmp/tpf/tracking.db"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_values() {
        let config = Config::default();
        assert!(config.tracking.enabled);
        assert_eq!(config.tracking.history_days, 90);
        assert!(config.tracking.database_path.is_none());
        assert_eq!(config.tee.mode, "failures");
        assert_eq!(config.tee.max_files, 20);
        assert_eq!(config.tee.max_file_size, 1_048_576);
        assert_eq!(config.tee.min_size, 500);
        assert!(config.hooks.exclude_commands.is_empty());
    }

    #[test]
    fn test_load_missing_file_returns_defaults() {
        let config = Config::load().expect("should return defaults");
        assert!(config.tracking.enabled);
        assert_eq!(config.tracking.history_days, 90);
    }

    #[test]
    fn test_resolve_db_path_default() {
        let config = Config::default();
        // Temporarily clear env var
        let prev = std::env::var("TPF_DB_PATH").ok();
        std::env::remove_var("TPF_DB_PATH");
        let path = config.resolve_db_path();
        assert!(path.to_string_lossy().ends_with("tpf/tracking.db"));
        // Restore
        if let Some(v) = prev {
            std::env::set_var("TPF_DB_PATH", v);
        }
    }

    #[test]
    fn test_resolve_db_path_env() {
        let config = Config::default();
        let prev = std::env::var("TPF_DB_PATH").ok();
        std::env::set_var("TPF_DB_PATH", "/tmp/test.db");
        let path = config.resolve_db_path();
        assert_eq!(path, PathBuf::from("/tmp/test.db"));
        // Restore
        std::env::remove_var("TPF_DB_PATH");
        if let Some(v) = prev {
            std::env::set_var("TPF_DB_PATH", v);
        }
    }

    #[test]
    fn test_parse_valid_toml() {
        let toml_str = r#"
[tracking]
enabled = false
history_days = 30

[tee]
mode = "always"
max_files = 10

[hooks]
exclude_commands = ["npm", "yarn"]
"#;
        let config: Config = toml::from_str(toml_str).expect("should parse");
        assert!(!config.tracking.enabled);
        assert_eq!(config.tracking.history_days, 30);
        assert_eq!(config.tee.mode, "always");
        assert_eq!(config.tee.max_files, 10);
        assert_eq!(config.hooks.exclude_commands, vec!["npm", "yarn"]);
    }
}
