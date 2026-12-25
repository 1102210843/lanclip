use lanclip_core::{
    inbox::{BatchRecord, InboxIndex, INBOX_INDEX_VERSION},
    PeerRecord, DEFAULT_INBOX_QUOTA,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use crate::APP_IDENTIFIER;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    pub device_name: String,
    pub peers: Vec<PeerRecord>,
    pub inbox_dir: String,
    pub inbox_quota_bytes: u64,
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
    /// UI language: "zh" or "en". Unknown persisted values fall back to Chinese.
    #[serde(default = "default_language")]
    pub language: String,
}

fn default_language() -> String {
    "zh".into()
}

pub fn normalize_language(value: &str) -> &'static str {
    if value.eq_ignore_ascii_case("en") {
        "en"
    } else {
        "zh"
    }
}

fn default_retention_days() -> u32 {
    lanclip_core::inbox::DEFAULT_RETENTION_DAYS
}

impl AppConfig {
    pub fn first_run() -> Self {
        Self {
            device_name: hostname::get()
                .ok()
                .and_then(|h| h.into_string().ok())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "My computer".into()),
            peers: Vec::new(),
            inbox_dir: default_inbox_dir().to_string_lossy().into_owned(),
            inbox_quota_bytes: DEFAULT_INBOX_QUOTA,
            retention_days: lanclip_core::inbox::DEFAULT_RETENTION_DAYS,
            language: default_language(),
        }
    }
    pub fn inbox_path(&self) -> PathBuf {
        PathBuf::from(&self.inbox_dir)
    }
    pub fn clean_device_name(&self) -> String {
        let filtered: String = self
            .device_name
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        if filtered.trim().is_empty() {
            "My computer".into()
        } else {
            filtered.trim().to_string()
        }
    }
}

static DATA_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Lets the Android host inject Tauri's app-private directory before any config is loaded.
pub fn set_app_data_root(root: PathBuf) {
    let _ = DATA_ROOT.set(root);
}

pub fn app_data_dir() -> PathBuf {
    if let Some(root) = DATA_ROOT.get() {
        return root.clone();
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Library/Application Support")
            .join(APP_IDENTIFIER)
    }
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(APP_IDENTIFIER)
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".config"))
            .join(APP_IDENTIFIER)
    }
}

pub fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn default_inbox_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    if let Some(root) = DATA_ROOT.get() {
        return root.join("Inbox");
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("LanClip").join("Inbox")
}

pub fn load_or_create(path: &Path) -> Result<AppConfig, String> {
    if !path.exists() {
        let config = AppConfig::first_run();
        save(path, &config)?;
        return Ok(config);
    }
    let bytes = fs::read(path).map_err(|e| format!("无法读取配置：{e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("配置文件格式无效：{e}"))
}

pub fn save(path: &Path, config: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录：{e}"))?;
    }
    let bytes = serde_json::to_vec_pretty(config).map_err(|e| format!("无法序列化配置：{e}"))?;
    let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    fs::write(&temp, bytes).map_err(|e| format!("无法保存配置：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&temp, fs::Permissions::from_mode(0o600));
    }
    replace_file(&temp, path).map_err(|e| format!("无法替换配置：{e}"))
}

fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) if to.exists() => {
            let _ = fs::remove_file(to);
            fs::rename(from, to)
        }
        Err(error) => Err(error),
    }
}

pub fn ensure_inbox(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("无法创建收件箱：{e}"))
}

pub fn inbox_bytes(path: &Path) -> u64 {
    fn walk(path: &Path, total: &mut u64) {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let name = entry.file_name();
            if meta.is_dir() {
                // Partial receives are bounded separately and are never part of completed usage.
                if name != ".incoming" {
                    walk(&path, total);
                }
            } else if meta.is_file() && !name.to_string_lossy().starts_with(".lanclip-batches.json")
            {
                *total = total.saturating_add(meta.len());
            }
        }
    }
    let mut total = 0;
    walk(path, &mut total);
    total
}

/// Metadata lives beside the inbox so changing inbox directories does not mix their histories.
pub fn inbox_index_path(inbox: &Path) -> PathBuf {
    inbox.join(".lanclip-batches.json")
}

/// Missing or unreadable metadata yields an empty index: unknown directories are never auto-deleted.
pub fn load_inbox_index(inbox: &Path) -> InboxIndex {
    let Ok(bytes) = fs::read(inbox_index_path(inbox)) else {
        return InboxIndex::default();
    };
    let Ok(mut index) = serde_json::from_slice::<InboxIndex>(&bytes) else {
        return InboxIndex::default();
    };
    if index.version != INBOX_INDEX_VERSION {
        return InboxIndex::default();
    }
    let mut seen = std::collections::HashSet::new();
    index.batches.retain(|batch| {
        let valid_name = !batch.name.is_empty()
            && !batch.name.contains(['/', '\\'])
            && batch.name != "."
            && batch.name != ".."
            && batch.name != ".incoming";
        valid_name && seen.insert(batch.name.clone()) && inbox.join(&batch.name).is_dir()
    });
    index
}

pub fn save_inbox_index(inbox: &Path, index: &InboxIndex) -> Result<(), String> {
    fs::create_dir_all(inbox).map_err(|e| format!("无法创建收件箱：{e}"))?;
    let bytes =
        serde_json::to_vec_pretty(index).map_err(|e| format!("无法序列化收件箱索引：{e}"))?;
    let path = inbox_index_path(inbox);
    let temp = inbox.join(format!(".lanclip-batches.json.tmp-{}", std::process::id()));
    fs::write(&temp, bytes).map_err(|e| format!("无法保存收件箱索引：{e}"))?;
    replace_file(&temp, &path).map_err(|e| format!("无法替换收件箱索引：{e}"))
}

/// Adds or updates the record for a just-committed batch.
pub fn record_batch(inbox: &Path, record: BatchRecord) -> Result<(), String> {
    let mut index = load_inbox_index(inbox);
    index.batches.retain(|batch| batch.name != record.name);
    index.batches.push(record);
    save_inbox_index(inbox, &index)
}

pub fn remove_batch_records(inbox: &Path, removed: &[BatchRecord]) -> Result<(), String> {
    let mut index = load_inbox_index(inbox);
    let names: std::collections::HashSet<&str> =
        removed.iter().map(|batch| batch.name.as_str()).collect();
    index
        .batches
        .retain(|batch| !names.contains(batch.name.as_str()));
    save_inbox_index(inbox, &index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip_and_name_cleaning() {
        let dir = std::env::temp_dir().join(format!("lanclip-config-{}", std::process::id()));
        let path = dir.join("config.json");
        let _ = fs::remove_dir_all(&dir);
        let mut config = AppConfig::first_run();
        config.device_name = "  My\nMac  ".into();
        assert_eq!(config.clean_device_name(), "MyMac");
        save(&path, &config).unwrap();
        let loaded = load_or_create(&path).unwrap();
        assert_eq!(loaded.device_name, config.device_name);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn language_defaults_to_chinese_and_normalizes() {
        let mut config = AppConfig::first_run();
        assert_eq!(config.language, "zh");
        config.language = "en".into();
        let mut value = serde_json::to_value(&config).unwrap();
        value.as_object_mut().unwrap().remove("language");
        let old: AppConfig = serde_json::from_value(value).unwrap();
        assert_eq!(old.language, "zh");
        assert_eq!(normalize_language("EN"), "en");
        assert_eq!(normalize_language("fr"), "zh");
    }

    #[test]
    fn inbox_index_ignores_unknown_and_missing_batches() {
        let dir = std::env::temp_dir().join(format!("lanclip-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("known")).unwrap();
        fs::create_dir_all(dir.join("unregistered")).unwrap();
        record_batch(
            &dir,
            BatchRecord {
                name: "known".into(),
                created_at_ms: 1,
                bytes: 4,
                file_count: 1,
            },
        )
        .unwrap();
        record_batch(
            &dir,
            BatchRecord {
                name: "gone".into(),
                created_at_ms: 2,
                bytes: 5,
                file_count: 1,
            },
        )
        .unwrap();
        let index = load_inbox_index(&dir);
        assert_eq!(index.batches.len(), 1);
        assert_eq!(index.batches[0].name, "known");
        assert_eq!(inbox_bytes(&dir), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn custom_inbox_must_be_empty_or_already_managed() {
        let dir = std::env::temp_dir().join(format!("lanclip-inbox-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("keep.txt"), b"user file").unwrap();
        assert!(prepare_custom_inbox(&dir).is_err());
        assert_eq!(fs::read(dir.join("keep.txt")).unwrap(), b"user file");
        fs::remove_file(dir.join("keep.txt")).unwrap();
        prepare_custom_inbox(&dir).unwrap();
        assert!(inbox_index_path(&dir).is_file());
        fs::create_dir_all(dir.join(".incoming/partial")).unwrap();
        fs::write(dir.join(".incoming/partial/file"), b"partial").unwrap();
        prepare_custom_inbox(&dir).unwrap();
        assert!(!dir.join(".incoming").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}

/// Removes partial receive directories left by an earlier crash. Only safe at startup, when the
/// single-instance desktop process cannot have an active incoming transfer.
#[allow(clippy::items_after_test_module)]
pub fn prepare_custom_inbox(inbox: &Path) -> Result<(), String> {
    if inbox.as_os_str().is_empty() {
        return Err("收件箱路径无效".into());
    }
    if inbox.exists() {
        if !inbox.is_dir() {
            return Err("收件箱路径不是文件夹".into());
        }
        if !inbox_index_path(inbox).is_file() {
            let has_entries = fs::read_dir(inbox)
                .map_err(|e| format!("无法读取所选文件夹：{e}"))?
                .next()
                .is_some();
            if has_entries {
                return Err("请选择空文件夹，或之前已经用作 LanClip 收件箱的文件夹；不能直接选择包含其他文件的目录".into());
            }
        }
    } else {
        fs::create_dir_all(inbox).map_err(|e| format!("无法创建收件箱：{e}"))?;
    }
    cleanup_incoming_temps(inbox)?;
    if !inbox_index_path(inbox).is_file() {
        save_inbox_index(inbox, &InboxIndex::default())?;
    }
    Ok(())
}

pub fn cleanup_incoming_temps(inbox: &Path) -> Result<(), String> {
    let incoming = inbox.join(".incoming");
    match fs::remove_dir_all(&incoming) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法清理未完成的接收文件：{error}")),
    }
}
