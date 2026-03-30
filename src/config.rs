//! Configuration loading from `~/.config/tpf/config.toml`.
//!
//! All fields have serde defaults — tpf works with no config file.
//! Database path resolution: `TPF_DB_PATH` env > config > `~/.local/share/tpf/tracking.db`.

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
    #[serde(default)]
    pub learn: LearnConfig,
    #[serde(default)]
    pub execution_shaping: ExecutionShapingConfig,
}

#[derive(Debug, Default, Deserialize)]
pub struct LearnConfig {
    #[serde(default)]
    pub enabled: bool,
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

#[derive(Debug, Default, Deserialize)]
pub struct ExecutionShapingConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub profiles: Vec<String>,
}

impl ExecutionShapingConfig {
    pub fn canonical_profiles(&self) -> Vec<String> {
        self.profiles
            .iter()
            .map(|profile| canonicalize_profile_name(profile))
            .collect()
    }

    pub fn active_profiles(&self) -> Vec<String> {
        unique_strings(
            self.canonical_profiles()
                .into_iter()
                .filter(|profile| crate::execution_shaping::is_known_profile(profile))
                .collect(),
        )
    }

    pub fn unknown_profiles(&self) -> Vec<String> {
        unique_strings(
            self.canonical_profiles()
                .into_iter()
                .filter(|profile| !profile.is_empty())
                .filter(|profile| !crate::execution_shaping::is_known_profile(profile))
                .collect(),
        )
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tracking: TrackingConfig::default(),
            tee: TeeConfig::default(),
            hooks: HooksConfig::default(),
            learn: LearnConfig::default(),
            execution_shaping: ExecutionShapingConfig::default(),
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

    pub fn set_learn_enabled(enabled: bool) -> Result<()> {
        let config_path =
            Self::config_path().context("Cannot determine home directory for config")?;
        if let Some(parent) = config_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create config dir: {}", parent.display()))?;
        }

        let content = if config_path.exists() {
            std::fs::read_to_string(&config_path)
                .with_context(|| format!("Failed to read: {}", config_path.display()))?
        } else {
            String::new()
        };

        let val = if enabled { "true" } else { "false" };
        let new_content = if content.contains("[learn]") {
            // Replace existing enabled line under [learn], or add it
            let mut result = String::new();
            let mut in_learn = false;
            let mut replaced = false;
            for line in content.lines() {
                if line.trim() == "[learn]" {
                    in_learn = true;
                    result.push_str(line);
                    result.push('\n');
                    continue;
                }
                if in_learn && line.trim_start().starts_with("enabled") {
                    result.push_str(&format!("enabled = {}\n", val));
                    replaced = true;
                    in_learn = false;
                    continue;
                }
                if in_learn && (line.starts_with('[') || line.trim().is_empty()) {
                    // Reached next section or blank line without finding enabled
                    if !replaced {
                        result.push_str(&format!("enabled = {}\n", val));
                        replaced = true;
                    }
                    in_learn = false;
                }
                result.push_str(line);
                result.push('\n');
            }
            if in_learn && !replaced {
                result.push_str(&format!("enabled = {}\n", val));
            }
            result
        } else {
            let mut result = content.clone();
            if !result.is_empty() && !result.ends_with('\n') {
                result.push('\n');
            }
            result.push_str(&format!("\n[learn]\nenabled = {}\n", val));
            result
        };

        std::fs::write(&config_path, &new_content)
            .with_context(|| format!("Failed to write: {}", config_path.display()))?;
        Ok(())
    }

    fn config_path() -> Option<PathBuf> {
        if let Ok(path) = std::env::var("TPF_CONFIG_PATH") {
            let trimmed = path.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
        Some(dirs::home_dir()?.join(".config/tpf/config.toml"))
    }

    fn default_db_path() -> PathBuf {
        dirs::home_dir()
            .map(|h| h.join(".local/share/tpf/tracking.db"))
            .unwrap_or_else(|| PathBuf::from("/tmp/tpf/tracking.db"))
    }
}

fn canonicalize_profile_name(name: &str) -> String {
    let mut canonical = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            canonical.push(ch.to_ascii_lowercase());
        } else {
            canonical.push('_');
        }
    }
    while canonical.contains("__") {
        canonical = canonical.replace("__", "_");
    }
    canonical.trim_matches('_').to_string()
}

fn unique_strings(values: Vec<String>) -> Vec<String> {
    let mut unique = Vec::new();
    for value in values {
        if !unique.contains(&value) {
            unique.push(value);
        }
    }
    unique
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
        assert!(!config.execution_shaping.enabled);
        assert!(config.execution_shaping.profiles.is_empty());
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

[execution_shaping]
enabled = true
profiles = ["git_status_porcelain_v1"]
"#;
        let config: Config = toml::from_str(toml_str).expect("should parse");
        assert!(!config.tracking.enabled);
        assert_eq!(config.tracking.history_days, 30);
        assert_eq!(config.tee.mode, "always");
        assert_eq!(config.tee.max_files, 10);
        assert_eq!(config.hooks.exclude_commands, vec!["npm", "yarn"]);
        assert!(config.execution_shaping.enabled);
        assert_eq!(
            config.execution_shaping.profiles,
            vec!["git_status_porcelain_v1"]
        );
    }

    #[test]
    fn test_execution_shaping_profile_names_are_canonicalized() {
        let config = ExecutionShapingConfig {
            enabled: true,
            profiles: vec![
                "git-status-porcelain-v1".to_string(),
                " Git_Status_Porcelain_V1 ".to_string(),
            ],
        };
        assert_eq!(
            config.canonical_profiles(),
            vec![
                "git_status_porcelain_v1".to_string(),
                "git_status_porcelain_v1".to_string()
            ]
        );
    }

    #[test]
    fn test_execution_shaping_unknown_profiles_are_reported() {
        let config = ExecutionShapingConfig {
            enabled: true,
            profiles: vec![
                "git_status_porcelain_v1".to_string(),
                "future-profile".to_string(),
                "future profile".to_string(),
            ],
        };
        assert_eq!(
            config.active_profiles(),
            vec!["git_status_porcelain_v1".to_string()]
        );
        assert_eq!(
            config.unknown_profiles(),
            vec!["future_profile".to_string()]
        );
    }
}
