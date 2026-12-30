//! Artifact store for progressive disclosure and stateful reread compression.

use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactMeta {
    pub handle: String,
    pub kind: String,
    pub created_at: String,
    pub source_cmd: String,
    pub filter_type: Option<String>,
    pub exit_code: Option<i32>,
    pub session_id: Option<String>,
    pub parent_handle: Option<String>,
    pub read_path: Option<String>,
    pub read_offset: Option<usize>,
    pub read_limit: Option<usize>,
    pub read_mode: Option<String>,
    pub content_hash: String,
    pub original_bytes: usize,
    pub stored_bytes: usize,
    pub truncated: bool,
    pub content_file: String,
}

#[derive(Debug)]
pub struct StoredArtifact {
    pub meta: ArtifactMeta,
    pub content: String,
}

pub struct StoreRequest<'a> {
    pub kind: &'a str,
    pub source_cmd: &'a str,
    pub content: &'a str,
    pub original_bytes: Option<usize>,
    pub filter_type: Option<&'a str>,
    pub exit_code: Option<i32>,
    pub session_id: Option<&'a str>,
    pub parent_handle: Option<&'a str>,
    pub read_path: Option<&'a str>,
    pub read_offset: Option<usize>,
    pub read_limit: Option<usize>,
    pub read_mode: Option<&'a str>,
    pub content_hash: Option<&'a str>,
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionReadState {
    pub handle: String,
    pub content_hash: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SessionState {
    reads: HashMap<String, SessionReadState>,
}

#[derive(Debug, Clone)]
struct ArtifactDirs {
    meta_dir: PathBuf,
    content_dir: PathBuf,
    session_dir: PathBuf,
}

impl ArtifactDirs {
    fn from_base(base_dir: &std::path::Path) -> Self {
        Self {
            meta_dir: base_dir.join("meta"),
            content_dir: base_dir.join("content"),
            session_dir: base_dir.join("sessions"),
        }
    }

    fn ensure(base_dir: &std::path::Path) -> std::io::Result<Self> {
        let dirs = Self::from_base(base_dir);
        #[cfg(unix)]
        let parent_existed = base_dir.parent().map(|p| p.exists()).unwrap_or(true);
        #[cfg(unix)]
        let base_existed = base_dir.exists();
        #[cfg(unix)]
        let meta_existed = dirs.meta_dir.exists();
        #[cfg(unix)]
        let content_existed = dirs.content_dir.exists();
        #[cfg(unix)]
        let session_existed = dirs.session_dir.exists();

        #[cfg(unix)]
        if let Some(parent) = base_dir.parent() {
            let _ = std::fs::create_dir_all(parent);
            if !parent_existed {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }

        std::fs::create_dir_all(&dirs.meta_dir)?;
        std::fs::create_dir_all(&dirs.content_dir)?;
        std::fs::create_dir_all(&dirs.session_dir)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !base_existed {
                let _ = std::fs::set_permissions(base_dir, std::fs::Permissions::from_mode(0o700));
            }
            if !meta_existed {
                let _ = std::fs::set_permissions(
                    &dirs.meta_dir,
                    std::fs::Permissions::from_mode(0o700),
                );
            }
            if !content_existed {
                let _ = std::fs::set_permissions(
                    &dirs.content_dir,
                    std::fs::Permissions::from_mode(0o700),
                );
            }
            if !session_existed {
                let _ = std::fs::set_permissions(
                    &dirs.session_dir,
                    std::fs::Permissions::from_mode(0o700),
                );
            }
        }

        Ok(dirs)
    }

    fn ensure_sandbox(base_dir: &std::path::Path) -> std::io::Result<Self> {
        let dirs = Self::from_base(base_dir);
        crate::config::ensure_private_sandbox_dir(&dirs.meta_dir)?;
        crate::config::ensure_private_sandbox_dir(&dirs.content_dir)?;
        crate::config::ensure_private_sandbox_dir(&dirs.session_dir)?;
        Ok(dirs)
    }

    fn store_text(&self, request: &StoreRequest<'_>) -> Result<ArtifactMeta> {
        let content_hash = request
            .content_hash
            .map(|value| value.to_string())
            .unwrap_or_else(|| content_hash(request.content));
        let handle = generate_handle(request.kind, &content_hash);
        let (stored_content, truncated_by_max) =
            truncate_content(request.content, request.max_bytes);
        let original_bytes = request.original_bytes.unwrap_or(request.content.len());
        let truncated = truncated_by_max || original_bytes > stored_content.len();
        let content_file = format!("{}.txt", handle);
        let content_path = self.content_dir.join(&content_file);
        std::fs::write(&content_path, &stored_content).with_context(|| {
            format!(
                "Failed to write artifact content: {}",
                content_path.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&content_path, std::fs::Permissions::from_mode(0o600));
        }

        let meta = ArtifactMeta {
            handle: handle.clone(),
            kind: request.kind.to_string(),
            created_at: Utc::now().to_rfc3339(),
            source_cmd: request.source_cmd.to_string(),
            filter_type: request.filter_type.map(|value| value.to_string()),
            exit_code: request.exit_code,
            session_id: request.session_id.map(|value| value.to_string()),
            parent_handle: request.parent_handle.map(|value| value.to_string()),
            read_path: request.read_path.map(|value| value.to_string()),
            read_offset: request.read_offset,
            read_limit: request.read_limit,
            read_mode: request.read_mode.map(|value| value.to_string()),
            content_hash,
            original_bytes,
            stored_bytes: stored_content.len(),
            truncated,
            content_file,
        };

        let meta_path = self.meta_dir.join(format!("{}.json", handle));
        let meta_json = serde_json::to_string_pretty(&meta)?;
        std::fs::write(&meta_path, meta_json).with_context(|| {
            format!("Failed to write artifact metadata: {}", meta_path.display())
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&meta_path, std::fs::Permissions::from_mode(0o600));
        }

        Ok(meta)
    }

    fn load_validated(&self, handle: &str) -> Result<StoredArtifact> {
        let meta_path = self.meta_dir.join(format!("{}.json", handle));
        let meta_content = std::fs::read_to_string(&meta_path)
            .with_context(|| format!("Artifact not found: {}", handle))?;
        let meta: ArtifactMeta = serde_json::from_str(&meta_content).with_context(|| {
            format!("Failed to parse artifact metadata: {}", meta_path.display())
        })?;
        if meta.handle != handle {
            anyhow::bail!("Artifact metadata handle mismatch");
        }
        if meta.content_file != format!("{}.txt", handle) {
            anyhow::bail!("Artifact metadata content path is invalid");
        }
        let content_path = self.content_dir.join(&meta.content_file);
        let content = std::fs::read_to_string(&content_path).with_context(|| {
            format!(
                "Failed to read artifact content: {}",
                content_path.display()
            )
        })?;
        Ok(StoredArtifact { meta, content })
    }

    fn latest_read(&self, session_id: &str, read_key: &str) -> Option<SessionReadState> {
        let state_path = self.session_state_path(session_id);
        let state = load_session_state(&state_path).ok()?;
        state.reads.get(read_key).cloned()
    }

    fn update_read_state(
        &self,
        session_id: &str,
        read_key: &str,
        handle: &str,
        content_hash: &str,
    ) -> Result<()> {
        let state_path = self.session_state_path(session_id);
        let lock_path = self
            .session_dir
            .join(format!("{}.lock", sanitize_session_id(session_id)));
        let _guard = SessionLock::acquire(&lock_path)?;
        let mut state = load_session_state(&state_path).unwrap_or_default();
        state.reads.insert(
            read_key.to_string(),
            SessionReadState {
                handle: handle.to_string(),
                content_hash: content_hash.to_string(),
            },
        );
        let json = serde_json::to_string_pretty(&state)?;
        let temp_path = state_path.with_extension("json.tmp");
        std::fs::write(&temp_path, json).with_context(|| {
            format!(
                "Failed to write temporary session state: {}",
                temp_path.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&temp_path, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&temp_path, &state_path)
            .with_context(|| format!("Failed to update session state: {}", state_path.display()))?;
        Ok(())
    }

    fn session_state_path(&self, session_id: &str) -> PathBuf {
        self.session_dir
            .join(format!("{}.json", sanitize_session_id(session_id)))
    }
}

pub struct ArtifactStore {
    primary: ArtifactDirs,
    primary_writable: bool,
    fallback_base: Option<PathBuf>,
}

impl ArtifactStore {
    pub fn open() -> Option<Self> {
        let explicit_dir = crate::config::non_empty_env("TPF_ARTIFACT_DIR");
        let base_dir = artifact_base_dir()?;
        let fallback_base = if explicit_dir.is_none() {
            Some(crate::config::sandbox_fallback_data_dir().join("artifacts"))
                .filter(|fb| fb != &base_dir)
        } else {
            None
        };

        match ArtifactDirs::ensure(&base_dir) {
            Ok(primary) => Some(Self {
                primary,
                primary_writable: true,
                fallback_base,
            }),
            Err(err) if crate::config::is_io_permission_error(&err) => {
                let fb = fallback_base?;
                ArtifactDirs::ensure_sandbox(&fb).ok()?;
                Some(Self {
                    primary: ArtifactDirs::from_base(&base_dir),
                    primary_writable: false,
                    fallback_base: Some(fb),
                })
            }
            Err(_) => None,
        }
    }

    fn fallback_dirs_for_write(&self) -> Result<Option<ArtifactDirs>> {
        let Some(ref fb_base) = self.fallback_base else {
            return Ok(None);
        };
        let dirs = ArtifactDirs::ensure_sandbox(fb_base).with_context(|| {
            format!(
                "Failed to initialize sandbox fallback artifact dir: {}",
                fb_base.display()
            )
        })?;
        Ok(Some(dirs))
    }

    fn fallback_dirs_for_read(&self) -> Option<ArtifactDirs> {
        let fb_base = self.fallback_base.as_ref()?;
        if !fb_base.exists() {
            return None;
        }
        crate::config::ensure_private_sandbox_dir(fb_base).ok()?;
        Some(ArtifactDirs::from_base(fb_base))
    }

    pub fn store_text(&self, request: StoreRequest<'_>) -> Result<ArtifactMeta> {
        if !self.primary_writable {
            let fb_dirs = self
                .fallback_dirs_for_write()?
                .context("Primary artifact store is read-only and no fallback is available")?;
            return fb_dirs.store_text(&request);
        }

        match self.primary.store_text(&request) {
            Ok(meta) => Ok(meta),
            Err(err) if crate::config::is_storage_permission_error(&err) => {
                match self.fallback_dirs_for_write()? {
                    Some(fb_dirs) => fb_dirs.store_text(&request),
                    None => Err(err),
                }
            }
            Err(err) => Err(err),
        }
    }

    pub fn load(&self, handle: &str) -> Result<StoredArtifact> {
        let handle = validate_handle(handle)?;
        match self.primary.load_validated(handle) {
            Ok(artifact) => Ok(artifact),
            Err(primary_err) => {
                if let Some(fb_dirs) = self.fallback_dirs_for_read() {
                    if fb_dirs.meta_dir.join(format!("{}.json", handle)).is_file() {
                        return fb_dirs.load_validated(handle);
                    }
                }
                Err(primary_err)
            }
        }
    }

    pub fn latest_read(&self, session_id: &str, read_key: &str) -> Option<SessionReadState> {
        self.primary.latest_read(session_id, read_key).or_else(|| {
            let fb_dirs = self.fallback_dirs_for_read()?;
            fb_dirs.latest_read(session_id, read_key)
        })
    }

    pub fn update_read_state(
        &self,
        session_id: &str,
        read_key: &str,
        handle: &str,
        content_hash: &str,
    ) -> Result<()> {
        if !self.primary_writable {
            let fb_dirs = self
                .fallback_dirs_for_write()?
                .context("Primary session store is read-only and no fallback is available")?;
            return fb_dirs.update_read_state(session_id, read_key, handle, content_hash);
        }

        match self
            .primary
            .update_read_state(session_id, read_key, handle, content_hash)
        {
            Ok(()) => Ok(()),
            Err(err) if crate::config::is_storage_permission_error(&err) => {
                match self.fallback_dirs_for_write()? {
                    Some(fb_dirs) => {
                        fb_dirs.update_read_state(session_id, read_key, handle, content_hash)
                    }
                    None => Err(err),
                }
            }
            Err(err) => Err(err),
        }
    }
}

pub fn detail_hint(handle: &str) -> String {
    format!("[detail: tpf detail {}]", handle)
}

pub fn artifact_base_dir() -> Option<PathBuf> {
    crate::config::non_empty_env("TPF_ARTIFACT_DIR")
        .or_else(|| crate::config::tpf_data_dir().map(|d| d.join("artifacts")))
}

pub fn content_hash(text: &str) -> String {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn load_session_state(path: &std::path::Path) -> Result<SessionState> {
    if !path.exists() {
        return Ok(SessionState::default());
    }
    let content = std::fs::read_to_string(path)?;
    let state = serde_json::from_str(&content)?;
    Ok(state)
}

fn validate_handle(handle: &str) -> Result<&str> {
    let trimmed = handle.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Artifact handle is empty");
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        anyhow::bail!("Artifact handle is invalid");
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        anyhow::bail!("Artifact handle is invalid");
    }
    Ok(trimmed)
}

fn truncate_content(content: &str, max_bytes: Option<usize>) -> (String, bool) {
    let Some(max_bytes) = max_bytes else {
        return (content.to_string(), false);
    };

    if content.len() <= max_bytes {
        return (content.to_string(), false);
    }

    let mut end = max_bytes;
    while end > 0 && !content.is_char_boundary(end) {
        end -= 1;
    }
    (content[..end].to_string(), true)
}

fn generate_handle(kind: &str, content_hash: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "art_{}_{}_{}",
        sanitize_session_id(kind),
        nanos,
        &content_hash[..8]
    )
}

fn sanitize_session_id(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

struct SessionLock {
    path: PathBuf,
}

impl SessionLock {
    fn acquire(path: &std::path::Path) -> Result<Self> {
        for _ in 0..50 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(_) => {
                    return Ok(Self {
                        path: path.to_path_buf(),
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(err) => return Err(err).context("Failed to acquire session lock"),
            }
        }
        anyhow::bail!("Timed out waiting for session lock");
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn with_store<T>(test: impl FnOnce(ArtifactStore, tempfile::TempDir) -> T) -> T {
        let _lock = ENV_LOCK.lock().unwrap();
        let tmp = tempfile::tempdir().expect("tempdir");
        let prev = std::env::var("TPF_ARTIFACT_DIR").ok();
        std::env::set_var("TPF_ARTIFACT_DIR", tmp.path());
        let store = ArtifactStore::open().expect("store");
        let output = test(store, tmp);
        std::env::remove_var("TPF_ARTIFACT_DIR");
        if let Some(value) = prev {
            std::env::set_var("TPF_ARTIFACT_DIR", value);
        }
        output
    }

    #[test]
    fn test_store_and_load_artifact() {
        with_store(|store, _tmp| {
            let meta = store
                .store_text(StoreRequest {
                    kind: "read",
                    source_cmd: "read /tmp/demo.md",
                    content: "hello\nworld",
                    original_bytes: None,
                    filter_type: Some("recipe:demo"),
                    exit_code: Some(0),
                    session_id: Some("session-1"),
                    parent_handle: None,
                    read_path: Some("/tmp/demo.md"),
                    read_offset: Some(1),
                    read_limit: Some(2),
                    read_mode: Some("doc"),
                    content_hash: None,
                    max_bytes: None,
                })
                .expect("store");

            let loaded = store.load(&meta.handle).expect("load");
            assert_eq!(loaded.content, "hello\nworld");
            assert_eq!(loaded.meta.read_mode.as_deref(), Some("doc"));
        });
    }

    #[test]
    fn test_update_read_state_round_trips() {
        with_store(|store, _tmp| {
            store
                .update_read_state("session-2", "file:1:20", "art_demo", "abc123")
                .expect("state");
            let state = store.latest_read("session-2", "file:1:20").expect("latest");
            assert_eq!(state.handle, "art_demo");
            assert_eq!(state.content_hash, "abc123");
        });
    }

    #[test]
    fn test_load_rejects_invalid_handle() {
        with_store(|store, _tmp| {
            let err = store
                .load("../escape")
                .expect_err("should reject invalid handle");
            assert!(err.to_string().contains("invalid"));
        });
    }

    #[test]
    fn test_store_text_respects_original_bytes_for_truncation() {
        with_store(|store, _tmp| {
            let meta = store
                .store_text(StoreRequest {
                    kind: "tee",
                    source_cmd: "cargo test",
                    content: "partial",
                    original_bytes: Some(100),
                    filter_type: Some("tee"),
                    exit_code: Some(1),
                    session_id: None,
                    parent_handle: None,
                    read_path: None,
                    read_offset: None,
                    read_limit: None,
                    read_mode: None,
                    content_hash: None,
                    max_bytes: None,
                })
                .expect("store");

            assert!(meta.truncated);
            assert_eq!(meta.original_bytes, 100);
            assert_eq!(meta.stored_bytes, "partial".len());
        });
    }
}
