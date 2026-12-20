use lanclip_core::{PeerRecord, DEFAULT_INBOX_QUOTA};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::APP_IDENTIFIER;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    pub device_name: String,
    pub peers: Vec<PeerRecord>,
    pub inbox_dir: String,
    pub inbox_quota_bytes: u64,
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

pub fn app_data_dir() -> PathBuf {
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
            if meta.is_dir() {
                walk(&path, total);
            } else if meta.is_file() {
                *total = total.saturating_add(meta.len());
            }
        }
    }
    let mut total = 0;
    walk(path, &mut total);
    total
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
}
