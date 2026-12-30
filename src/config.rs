//! Configuration loading from `$TPF_CONFIG_PATH`, `$TPF_CONFIG_DIR/config.toml`,
//! or `$TPF_HOME/.config/tpf/config.toml` (falling back to `~/.config/tpf/config.toml`).
//!
//! All fields have serde defaults - tpf works with no config file.
//! Database path resolution: `TPF_DB_PATH` env > config > `$TPF_DATA_DIR/tracking.db`
//! > `$TPF_HOME/.local/share/tpf/tracking.db` > `~/.local/share/tpf/tracking.db`.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Read an environment variable, trimming whitespace; returns `None` if unset or empty.
pub(crate) fn non_empty_env(var: &str) -> Option<PathBuf> {
    let val = std::env::var(var).ok()?;
    let trimmed = val.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Detect a self-contained operational root (e.g. `~/agent-ops`) from an executable path
/// shaped like `<ops_root>/bin/tpf`.
pub fn ops_root_from_exe(exe_path: &Path) -> Option<PathBuf> {
    let bin_dir = exe_path.parent()?;
    if bin_dir.file_name() != Some(OsStr::new("bin")) {
        return None;
    }
    let ops_root = bin_dir.parent()?;
    if ops_root.file_name() == Some(OsStr::new("agent-ops"))
        || ops_root.join("config/tpf").is_dir()
        || ops_root.join("state").is_dir()
    {
        Some(ops_root.to_path_buf())
    } else {
        None
    }
}

/// Active state isolation domain (`TPF_STATE_DOMAIN`, sanitized, default `"general"`).
/// Rejects path separators or traversal components to guarantee strict domain isolation.
pub fn tpf_state_domain() -> String {
    match std::env::var("TPF_STATE_DOMAIN") {
        Ok(raw) => {
            let trimmed = raw.trim();
            if !trimmed.is_empty()
                && !trimmed.contains("..")
                && trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                trimmed.to_string()
            } else {
                "general".to_string()
            }
        }
        Err(_) => "general".to_string(),
    }
}

fn current_ops_root() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| ops_root_from_exe(&exe))
}

/// Base home directory for TPF paths (`TPF_HOME` > `dirs::home_dir()`).
pub fn tpf_home_dir() -> Option<PathBuf> {
    non_empty_env("TPF_HOME").or_else(dirs::home_dir)
}

/// TPF configuration directory:
/// `TPF_CONFIG_DIR` > `$TPF_HOME/.config/tpf` > `<ops_root>/config/tpf` > `~/.config/tpf`.
pub fn tpf_config_dir() -> Option<PathBuf> {
    tpf_config_dir_with_exe(current_ops_root().as_deref())
}

fn tpf_config_dir_with_exe(ops_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = non_empty_env("TPF_CONFIG_DIR") {
        return Some(dir);
    }
    if let Some(home) = non_empty_env("TPF_HOME") {
        return Some(home.join(".config/tpf"));
    }
    if let Some(root) = ops_root {
        return Some(root.join("config/tpf"));
    }
    dirs::home_dir().map(|h| h.join(".config/tpf"))
}

/// TPF data directory:
/// `TPF_DATA_DIR` > `$TPF_HOME/.local/share/tpf` > `<ops_root>/state/<domain>/tpf`
/// > `~/.local/share/tpf/<domain>` inside a `.tpf-quarantine-domain` tree > `~/.local/share/tpf`.
pub fn tpf_data_dir() -> Option<PathBuf> {
    tpf_data_dir_with_exe(current_ops_root().as_deref())
}

fn tpf_data_dir_with_exe(ops_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = non_empty_env("TPF_DATA_DIR") {
        return Some(dir);
    }
    if let Some(home) = non_empty_env("TPF_HOME") {
        return Some(home.join(".local/share/tpf"));
    }
    if let Some(root) = ops_root {
        return Some(root.join("state").join(tpf_state_domain()).join("tpf"));
    }
    let base = dirs::home_dir()?.join(".local/share/tpf");
    let domain = std::env::current_dir()
        .ok()
        .and_then(|cwd| marker_domain(&cwd));
    Some(match domain {
        Some(domain) => base.join(domain),
        None => base,
    })
}

/// Domain pinned by the nearest `.tpf-quarantine-domain` file at or above `cwd`.
/// An unreadable or invalid marker yields `quarantine`, never the shared store.
fn marker_domain(cwd: &Path) -> Option<String> {
    let marker = cwd
        .ancestors()
        .map(|dir| dir.join(".tpf-quarantine-domain"))
        .find(|path| path.is_file())?;
    let raw = std::fs::read_to_string(marker).unwrap_or_default();
    let domain = raw.trim();
    let valid = !domain.is_empty()
        && !domain.eq_ignore_ascii_case("general")
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    Some(if valid { domain } else { "quarantine" }.to_string())
}

/// Active domain for isolating state across general and quarantined trees.
/// Checks `TPF_STATE_DOMAIN` first (when explicitly set and non-default), then
/// `.tpf-quarantine-domain` markers, defaulting to `"general"`.
pub fn active_isolation_domain() -> String {
    if non_empty_env("TPF_STATE_DOMAIN").is_some() {
        let domain = tpf_state_domain();
        if domain != "general" {
            return domain;
        }
    }
    if let Some(marker) = std::env::current_dir()
        .ok()
        .and_then(|cwd| marker_domain(&cwd))
    {
        return marker;
    }
    tpf_state_domain()
}

#[cfg(unix)]
fn current_euid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    use std::sync::OnceLock;

    static EUID: OnceLock<Option<u32>> = OnceLock::new();
    *EUID.get_or_init(|| {
        // A freshly created unlinked tempfile always carries the process's kernel euid.
        if let Ok(file) = tempfile::tempfile() {
            if let Ok(meta) = file.metadata() {
                return Some(meta.uid());
            }
        }
        dirs::home_dir()
            .and_then(|h| std::fs::metadata(h).ok())
            .map(|m| m.uid())
    })
}

fn current_user_tag() -> String {
    #[cfg(unix)]
    if let Some(uid) = current_euid() {
        return uid.to_string();
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .map(|u| {
            u.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect::<String>()
        })
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "default".to_string())
}

fn explicit_data_store_suffix() -> Option<String> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let explicit = non_empty_env("TPF_DATA_DIR").or_else(|| non_empty_env("TPF_HOME"))?;
    let mut hasher = DefaultHasher::new();
    explicit.hash(&mut hasher);
    Some(format!("{:08x}", hasher.finish() as u32))
}

pub(crate) fn sandbox_fallback_root() -> PathBuf {
    std::env::temp_dir().join(format!("tpf-sandbox-{}", current_user_tag()))
}

/// Per-user, domain-isolated sandbox fallback root under `std::env::temp_dir()`.
/// Used for ephemeral recovery artifacts and failure tee logs when the primary
/// data directory is read-only inside a `workspace-write` sandbox.
pub fn sandbox_fallback_data_dir() -> PathBuf {
    let domain = active_isolation_domain();
    let scoped_domain = match explicit_data_store_suffix() {
        Some(suffix) => format!("{}-{}", domain, suffix),
        None => domain,
    };
    sandbox_fallback_root().join(scoped_domain)
}

/// Creates and validates a private (`0o700`), user-owned, non-symlink directory tree
/// rooted under `sandbox_fallback_root()`, rejecting `/tmp` symlink or ownership squatting.
pub(crate) fn ensure_private_sandbox_dir(target: &Path) -> std::io::Result<()> {
    let root = sandbox_fallback_root();
    let rel = target.strip_prefix(&root).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "sandbox fallback target lies outside sandbox_fallback_root",
        )
    })?;

    #[cfg(unix)]
    {
        let expected_uid = current_euid();
        ensure_private_component(&root, expected_uid)?;
        let mut cur = root;
        for comp in rel.components() {
            cur.push(comp);
            ensure_private_component(&cur, expected_uid)?;
        }
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let _ = rel;
        std::fs::create_dir_all(target)
    }
}

#[cfg(unix)]
fn ensure_private_component(dir: &Path, expected_uid: Option<u32>) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    match builder.create(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }

    let meta = std::fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "refusing non-directory or symlink sandbox path: {}",
                dir.display()
            ),
        ));
    }
    if let Some(uid) = expected_uid {
        if meta.uid() != uid {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing sandbox path owned by uid {} (expected {}): {}",
                    meta.uid(),
                    uid,
                    dir.display()
                ),
            ));
        }
    }
    if (meta.mode() & 0o077) != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let recheck = std::fs::symlink_metadata(dir)?;
        if (recheck.mode() & 0o077) != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("unable to enforce 0700 on sandbox path: {}", dir.display()),
            ));
        }
    }
    Ok(())
}

pub(crate) fn is_io_permission_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
    )
}

pub(crate) fn is_storage_permission_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(is_io_permission_error)
    })
}

/// TPF recipes directory (`TPF_RECIPES_DIR` > `$TPF_CONFIG_DIR/recipes`).
pub fn recipes_dir() -> Option<PathBuf> {
    non_empty_env("TPF_RECIPES_DIR").or_else(|| tpf_config_dir().map(|d| d.join("recipes")))
}

/// TPF tee capture directory (`TPF_TEE_DIR` > `$TPF_DATA_DIR/tee`).
pub fn tee_dir() -> Option<PathBuf> {
    non_empty_env("TPF_TEE_DIR").or_else(|| tpf_data_dir().map(|d| d.join("tee")))
}

/// TPF learn capture directory (`TPF_LEARN_DIR` > `$TPF_DATA_DIR/learn`).
pub fn learn_dir() -> Option<PathBuf> {
    non_empty_env("TPF_LEARN_DIR").or_else(|| tpf_data_dir().map(|d| d.join("learn")))
}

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
    #[serde(default)]
    pub fallback_executables: HashMap<String, String>,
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
            fallback_executables: HashMap::new(),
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
    /// Only substitute an explicitly configured, absent bare name. Do not retry
    /// a broken interpreter, mask permission errors, or change the child's PATH.
    pub fn resolve_command<'a>(&'a self, name: &'a str) -> &'a str {
        let Some(target) = self.fallback_executables.get(name) else {
            return name;
        };
        if Path::new(name).file_name() != Some(OsStr::new(name)) || !Path::new(target).is_absolute()
        {
            return name;
        }
        let Some(path) = std::env::var_os("PATH") else {
            return name;
        };
        for dir in std::env::split_paths(&path) {
            match dir.join(name).symlink_metadata() {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                _ => return name,
            }
        }
        target
    }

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
        if let Some(env_path) = non_empty_env("TPF_DB_PATH") {
            return env_path;
        }
        if let Some(ref db_path) = self.tracking.database_path {
            return db_path.clone();
        }
        Self::default_db_path()
    }

    pub fn set_learn_enabled(enabled: bool) -> Result<()> {
        let config_path = Self::config_path().context("Cannot determine TPF config directory")?;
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
        non_empty_env("TPF_CONFIG_PATH").or_else(|| tpf_config_dir().map(|d| d.join("config.toml")))
    }

    fn default_db_path() -> PathBuf {
        tpf_data_dir()
            .map(|d| d.join("tracking.db"))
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
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        saved: Vec<(&'static str, Option<String>)>,
    }

    impl EnvGuard {
        fn capture(keys: &[&'static str]) -> Self {
            let saved = keys.iter().map(|&k| (k, std::env::var(k).ok())).collect();
            Self { saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in self.saved.drain(..) {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
        }
    }

    const ALL_TPF_PATH_VARS: &[&str] = &[
        "TPF_HOME",
        "TPF_CONFIG_DIR",
        "TPF_DATA_DIR",
        "TPF_CONFIG_PATH",
        "TPF_DB_PATH",
        "TPF_RECIPES_DIR",
        "TPF_TEE_DIR",
        "TPF_LEARN_DIR",
        "TPF_ARTIFACT_DIR",
    ];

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
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(ALL_TPF_PATH_VARS);
        std::env::set_var(
            "TPF_CONFIG_PATH",
            "/tmp/tpf_nonexistent_config_for_test.toml",
        );
        let config = Config::load().expect("should return defaults");
        assert!(config.tracking.enabled);
        assert_eq!(config.tracking.history_days, 90);
    }

    #[test]
    fn test_resolve_db_path_default() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(ALL_TPF_PATH_VARS);
        for k in ALL_TPF_PATH_VARS {
            std::env::remove_var(k);
        }
        let config = Config::default();
        let path = config.resolve_db_path();
        assert!(path.to_string_lossy().ends_with("tpf/tracking.db"));
    }

    #[test]
    fn test_resolve_db_path_env() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(ALL_TPF_PATH_VARS);
        std::env::set_var("TPF_DB_PATH", "/tmp/test.db");
        let config = Config::default();
        let path = config.resolve_db_path();
        assert_eq!(path, PathBuf::from("/tmp/test.db"));
    }

    #[test]
    fn test_tpf_home_and_override_hierarchy() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(ALL_TPF_PATH_VARS);
        for k in ALL_TPF_PATH_VARS {
            std::env::remove_var(k);
        }

        std::env::set_var("TPF_HOME", "/tmp/tpf-home");
        assert_eq!(tpf_home_dir(), Some(PathBuf::from("/tmp/tpf-home")));
        assert_eq!(
            tpf_config_dir(),
            Some(PathBuf::from("/tmp/tpf-home/.config/tpf"))
        );
        assert_eq!(
            tpf_data_dir(),
            Some(PathBuf::from("/tmp/tpf-home/.local/share/tpf"))
        );
        assert_eq!(
            recipes_dir(),
            Some(PathBuf::from("/tmp/tpf-home/.config/tpf/recipes"))
        );
        assert_eq!(
            tee_dir(),
            Some(PathBuf::from("/tmp/tpf-home/.local/share/tpf/tee"))
        );
        assert_eq!(
            learn_dir(),
            Some(PathBuf::from("/tmp/tpf-home/.local/share/tpf/learn"))
        );
        assert_eq!(
            Config::config_path(),
            Some(PathBuf::from("/tmp/tpf-home/.config/tpf/config.toml"))
        );
        assert_eq!(
            Config::default_db_path(),
            PathBuf::from("/tmp/tpf-home/.local/share/tpf/tracking.db")
        );

        // Specific dir overrides win over TPF_HOME
        std::env::set_var("TPF_CONFIG_DIR", "/tmp/tpf-cfg");
        std::env::set_var("TPF_DATA_DIR", "/tmp/tpf-data");
        assert_eq!(tpf_config_dir(), Some(PathBuf::from("/tmp/tpf-cfg")));
        assert_eq!(tpf_data_dir(), Some(PathBuf::from("/tmp/tpf-data")));
        assert_eq!(recipes_dir(), Some(PathBuf::from("/tmp/tpf-cfg/recipes")));
        assert_eq!(tee_dir(), Some(PathBuf::from("/tmp/tpf-data/tee")));
        assert_eq!(learn_dir(), Some(PathBuf::from("/tmp/tpf-data/learn")));

        // Blank/whitespace env vars are ignored
        std::env::set_var("TPF_CONFIG_PATH", "   ");
        assert_eq!(
            Config::config_path(),
            Some(PathBuf::from("/tmp/tpf-cfg/config.toml"))
        );
        std::env::set_var("TPF_DB_PATH", "  ");
        assert_eq!(
            Config::default().resolve_db_path(),
            PathBuf::from("/tmp/tpf-data/tracking.db")
        );

        // Leaf overrides win over TPF_CONFIG_DIR / TPF_DATA_DIR
        std::env::set_var("TPF_RECIPES_DIR", "/tmp/custom-recipes");
        std::env::set_var("TPF_TEE_DIR", "/tmp/custom-tee");
        std::env::set_var("TPF_LEARN_DIR", "/tmp/custom-learn");
        std::env::set_var("TPF_CONFIG_PATH", "/tmp/custom.toml");
        assert_eq!(recipes_dir(), Some(PathBuf::from("/tmp/custom-recipes")));
        assert_eq!(tee_dir(), Some(PathBuf::from("/tmp/custom-tee")));
        assert_eq!(learn_dir(), Some(PathBuf::from("/tmp/custom-learn")));
        assert_eq!(
            Config::config_path(),
            Some(PathBuf::from("/tmp/custom.toml"))
        );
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

    #[test]
    fn test_ops_root_from_exe_and_state_domain() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&[
            "TPF_HOME",
            "TPF_CONFIG_DIR",
            "TPF_DATA_DIR",
            "TPF_STATE_DOMAIN",
        ]);
        for k in [
            "TPF_HOME",
            "TPF_CONFIG_DIR",
            "TPF_DATA_DIR",
            "TPF_STATE_DOMAIN",
        ] {
            std::env::remove_var(k);
        }

        let ops_exe = Path::new("/Users/tester/agent-ops/bin/tpf");
        assert_eq!(
            ops_root_from_exe(ops_exe),
            Some(PathBuf::from("/Users/tester/agent-ops"))
        );
        assert_eq!(
            ops_root_from_exe(Path::new("/Users/tester/.cargo/bin/tpf")),
            None
        );

        let ops_root = Path::new("/Users/tester/agent-ops");
        assert_eq!(
            tpf_config_dir_with_exe(Some(ops_root)),
            Some(PathBuf::from("/Users/tester/agent-ops/config/tpf"))
        );
        assert_eq!(
            tpf_data_dir_with_exe(Some(ops_root)),
            Some(PathBuf::from("/Users/tester/agent-ops/state/general/tpf"))
        );

        std::env::set_var("TPF_STATE_DOMAIN", "fab-isolated");
        assert_eq!(
            tpf_data_dir_with_exe(Some(ops_root)),
            Some(PathBuf::from(
                "/Users/tester/agent-ops/state/fab-isolated/tpf"
            ))
        );

        std::env::set_var("TPF_STATE_DOMAIN", "../escape");
        assert_eq!(tpf_state_domain(), "general");
    }

    #[test]
    fn test_marker_domain() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let nested = tmp.path().join("a/b");
        std::fs::create_dir_all(&nested).expect("nested dirs");
        assert_eq!(marker_domain(&nested), None);

        let marker = tmp.path().join(".tpf-quarantine-domain");
        for (content, expected) in [
            ("fab-isolated\n", "fab-isolated"),
            ("", "quarantine"),
            ("general", "quarantine"),
            ("../escape", "quarantine"),
        ] {
            std::fs::write(&marker, content).expect("write marker");
            assert_eq!(marker_domain(&nested).as_deref(), Some(expected));
        }
    }
}
