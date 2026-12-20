use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use thiserror::Error;

use crate::{
    model::{FileEntry, FileKind, FileManifest},
    MAX_FILE_ENTRIES,
};

pub const MAX_PATH_BYTES: usize = 2048;
pub const MAX_COMPONENT_BYTES: usize = 255;

#[derive(Debug, Error)]
pub enum FileError {
    #[error("找不到文件或无权读取：{0}")]
    Unreadable(String),
    #[error("不支持共享此项目：{0}")]
    Unsupported(String),
    #[error("文件清单无效：{0}")]
    InvalidManifest(String),
    #[error("文件过多或路径过长")]
    TooLarge,
    #[error("文件名不是有效 Unicode")]
    NonUnicodeName,
}

#[derive(Clone, Debug)]
pub struct SourceEntry {
    /// Index in the manifest.
    pub index: u32,
    pub source: PathBuf,
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
}

/// Enumerates selected paths for sharing. Symlinks and special files reject the whole selection.
pub fn collect_files(paths: &[String]) -> Result<(FileManifest, Vec<SourceEntry>), FileError> {
    if paths.is_empty() {
        return Err(FileError::Unsupported("没有文件".into()));
    }
    let mut entries = Vec::new();
    for selected in paths {
        let path = PathBuf::from(selected);
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| FileError::Unreadable(format!("{} ({e})", display_path(&path))))?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(FileError::NonUnicodeName)?
            .to_string();
        if name.is_empty() {
            return Err(FileError::Unsupported("无效的文件名".into()));
        }
        walk(&path, &name, &meta, &mut entries, 0)?;
        if entries.len() > MAX_FILE_ENTRIES {
            return Err(FileError::TooLarge);
        }
    }
    entries.sort_by(|a: &(FileEntry, Option<SourceEntry>), b| a.0.path.cmp(&b.0.path));
    let manifest = FileManifest {
        entries: entries.iter().map(|(e, _)| e.clone()).collect(),
    };
    validate_manifest(&manifest)?;
    let sources = entries
        .into_iter()
        .enumerate()
        .filter_map(|(index, (_, source))| {
            source.map(|mut s| {
                s.index = index as u32;
                s
            })
        })
        .collect();
    Ok((manifest, sources))
}

fn walk(
    path: &Path,
    relative: &str,
    meta: &fs::Metadata,
    out: &mut Vec<(FileEntry, Option<SourceEntry>)>,
    depth: usize,
) -> Result<(), FileError> {
    if depth > 128 {
        return Err(FileError::Unsupported("目录层级过深".into()));
    }
    if out.len() >= MAX_FILE_ENTRIES {
        return Err(FileError::TooLarge);
    }
    if relative.len() > MAX_PATH_BYTES {
        return Err(FileError::TooLarge);
    }
    let kind = meta.file_type();
    if kind.is_symlink() {
        return Err(FileError::Unsupported(format!(
            "符号链接或重解析点：{relative}"
        )));
    }
    if kind.is_dir() {
        out.push((
            FileEntry {
                path: relative.to_string(),
                kind: FileKind::Directory,
            },
            None,
        ));
        let mut children = fs::read_dir(path)
            .map_err(|e| FileError::Unreadable(format!("{relative} ({e})")))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| FileError::Unreadable(format!("{relative} ({e})")))?;
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let name = child
                .file_name()
                .into_string()
                .map_err(|_| FileError::NonUnicodeName)?;
            if name.is_empty() || name == "." || name == ".." {
                return Err(FileError::Unsupported("无效的子项名称".into()));
            }
            let child_rel = format!("{relative}/{name}");
            let child_path = child.path();
            let child_meta = fs::symlink_metadata(&child_path)
                .map_err(|e| FileError::Unreadable(format!("{child_rel} ({e})")))?;
            walk(&child_path, &child_rel, &child_meta, out, depth + 1)?;
        }
        return Ok(());
    }
    if kind.is_file() {
        out.push((
            FileEntry {
                path: relative.to_string(),
                kind: FileKind::File { size: meta.len() },
            },
            Some(SourceEntry {
                index: 0,
                source: path.to_path_buf(),
                size: meta.len(),
                modified: meta.modified().ok(),
            }),
        ));
        return Ok(());
    }
    Err(FileError::Unsupported(format!(
        "不是普通文件或目录：{relative}"
    )))
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Shape and path rules for manifests received from a paired peer.
pub fn validate_manifest(manifest: &FileManifest) -> Result<(), FileError> {
    if manifest.entries.is_empty() {
        return Err(FileError::InvalidManifest("清单为空".into()));
    }
    if manifest.entries.len() > MAX_FILE_ENTRIES {
        return Err(FileError::TooLarge);
    }
    let mut seen = HashSet::new();
    let mut kinds: HashMap<String, bool> = HashMap::new();
    for entry in &manifest.entries {
        validate_relative_path(&entry.path)?;
        let key = entry.path.to_lowercase();
        if !seen.insert(key.clone()) {
            return Err(FileError::InvalidManifest("路径重复".into()));
        }
        let is_dir = entry.is_dir();
        if let Some(parent) = key.rsplit_once('/').map(|(p, _)| p) {
            if kinds.get(parent) != Some(&true) {
                return Err(FileError::InvalidManifest("缺少父目录条目".into()));
            }
        }
        if kinds.contains_key(&key) {
            return Err(FileError::InvalidManifest("路径重复".into()));
        }
        kinds.insert(key, is_dir);
        if let (FileKind::File { size }, false) = (&entry.kind, is_dir) {
            if *size > u64::MAX / 2 {
                return Err(FileError::TooLarge);
            }
        }
    }
    let total = manifest
        .entries
        .iter()
        .try_fold(0u64, |acc, e| acc.checked_add(e.size()))
        .ok_or(FileError::TooLarge)?;
    if total > u64::MAX / 2 {
        return Err(FileError::TooLarge);
    }
    Ok(())
}

fn validate_relative_path(path: &str) -> Result<(), FileError> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\u{0}')
    {
        return Err(FileError::InvalidManifest("非法路径".into()));
    }
    for component in path.split('/') {
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.len() > MAX_COMPONENT_BYTES
        {
            return Err(FileError::InvalidManifest("非法路径分量".into()));
        }
    }
    if path.starts_with("//") || path.contains("//") {
        return Err(FileError::InvalidManifest("非法路径".into()));
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct PreparedEntry {
    pub original: String,
    /// Platform-safe relative path. Always uses '/' separators.
    pub safe_path: String,
    pub kind: FileKind,
}

#[derive(Clone, Debug)]
pub struct PreparedManifest {
    pub entries: Vec<PreparedEntry>,
    pub renamed: u32,
    pub total_bytes: u64,
    pub file_count: u32,
}

/// Applies receiver-local filename rules without ever allowing a path outside the batch directory.
pub fn prepare_manifest(
    manifest: &FileManifest,
    windows: bool,
) -> Result<PreparedManifest, FileError> {
    validate_manifest(manifest)?;
    let mut used: HashSet<String> = HashSet::new();
    let mut dir_map: HashMap<String, String> = HashMap::new();
    let mut entries = Vec::with_capacity(manifest.entries.len());
    let mut renamed = 0u32;
    for entry in &manifest.entries {
        let (parent_original, last) = match entry.path.rsplit_once('/') {
            Some((p, n)) => (Some(p), n),
            None => (None, entry.path.as_str()),
        };
        let parent_safe = if let Some(parent) = parent_original {
            dir_map
                .get(parent)
                .cloned()
                .ok_or_else(|| FileError::InvalidManifest("缺少父目录映射".into()))?
        } else {
            String::new()
        };
        let (mut component, was_changed) = sanitize_component(last, windows);
        let mut changed = was_changed;
        let stem_path = if parent_safe.is_empty() {
            component.clone()
        } else {
            format!("{parent_safe}/{component}")
        };
        if used.contains(&stem_path.to_lowercase()) {
            let mut n = 2u32;
            loop {
                let candidate = add_suffix(&component, n);
                let candidate_path = if parent_safe.is_empty() {
                    candidate.clone()
                } else {
                    format!("{parent_safe}/{candidate}")
                };
                if !used.contains(&candidate_path.to_lowercase()) {
                    component = candidate;
                    changed = true;
                    break;
                }
                n += 1;
            }
        }
        let safe_path = if parent_safe.is_empty() {
            component
        } else {
            format!("{parent_safe}/{component}")
        };
        used.insert(safe_path.to_lowercase());
        if entry.is_dir() {
            dir_map.insert(entry.path.clone(), safe_path.clone());
        }
        if changed {
            renamed += 1;
        }
        entries.push(PreparedEntry {
            original: entry.path.clone(),
            safe_path,
            kind: entry.kind,
        });
    }
    Ok(PreparedManifest {
        total_bytes: manifest.total_bytes(),
        file_count: manifest.file_count(),
        renamed,
        entries,
    })
}

fn add_suffix(component: &str, n: u32) -> String {
    let suffix = format!(" ({n})");
    let (stem, extension) = match component.rfind('.') {
        Some(pos) if pos > 0 => (&component[..pos], &component[pos..]),
        _ => (component, ""),
    };
    let mut result = format!("{stem}{suffix}{extension}");
    while result.len() > MAX_COMPONENT_BYTES {
        if stem.is_empty() {
            result = format!("_{suffix}");
            break;
        }
        let mut cut = stem.len().saturating_sub(1);
        while !stem.is_char_boundary(cut) {
            cut = cut.saturating_sub(1);
        }
        result = format!("{}{suffix}{extension}", &stem[..cut]);
        if cut == 0 {
            break;
        }
    }
    result
}

fn sanitize_component(component: &str, windows: bool) -> (String, bool) {
    let mut result = String::with_capacity(component.len());
    let mut changed = false;
    for ch in component.chars() {
        let invalid = ch == '\0'
            || ch == '/'
            || ch == '\\'
            || ch.is_control()
            || (windows && matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'));
        if invalid {
            changed = true;
            result.push('_');
        } else {
            result.push(ch);
        }
    }
    if result.is_empty() || result == "." || result == ".." {
        changed = true;
        result = "_".into();
    }
    if windows {
        while result.ends_with(' ') || result.ends_with('.') {
            result.pop();
            changed = true;
        }
        if result.is_empty() {
            result = "_".into();
            changed = true;
        }
        let base = result
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.len() == 4
                && (base.starts_with("COM") || base.starts_with("LPT"))
                && base.as_bytes()[3].is_ascii_digit());
        if reserved {
            result.insert(0, '_');
            changed = true;
        }
    }
    let truncated = truncate_utf8(&result, 200);
    if truncated.len() != result.len() {
        changed = true;
    }
    (truncated, changed)
}

fn truncate_utf8(value: &str, maximum: usize) -> String {
    if value.len() <= maximum {
        return value.to_string();
    }
    let mut end = maximum;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> FileEntry {
        FileEntry {
            path: path.into(),
            kind: FileKind::File { size: 1 },
        }
    }
    fn dir(path: &str) -> FileEntry {
        FileEntry {
            path: path.into(),
            kind: FileKind::Directory,
        }
    }

    #[test]
    fn rejects_traversal_and_missing_parents() {
        for path in ["../secret", "/abs", "a//b", "a/./b", "a/", "."] {
            let manifest = FileManifest {
                entries: vec![file(path)],
            };
            assert!(validate_manifest(&manifest).is_err(), "{path}");
        }
        assert!(validate_manifest(&FileManifest {
            entries: vec![file("a/b")]
        })
        .is_err());
        assert!(validate_manifest(&FileManifest {
            entries: vec![dir("a"), file("a/b")]
        })
        .is_ok());
    }

    #[test]
    fn windows_names_are_sanitized_and_collisions_do_not_overwrite() {
        let manifest = FileManifest {
            entries: vec![
                file("A:1.txt"),
                file("A_1.txt"),
                file("CON"),
                file("with space. "),
                file("x/../y"),
            ],
        };
        assert!(prepare_manifest(&manifest, true).is_err());
        let manifest = FileManifest {
            entries: vec![
                file("A:1.txt"),
                file("A_1.txt"),
                file("CON"),
                file("with space. "),
            ],
        };
        let prepared = prepare_manifest(&manifest, true).unwrap();
        let names: Vec<_> = prepared
            .entries
            .iter()
            .map(|e| e.safe_path.as_str())
            .collect();
        assert_eq!(names[0], "A_1.txt");
        assert_ne!(names[0], names[1]);
        assert_eq!(names[2], "_CON");
        assert_eq!(names[3], "with space");
        assert!(prepared.renamed >= 3);
    }

    #[test]
    fn dir_children_follow_renamed_directories() {
        let manifest = FileManifest {
            entries: vec![dir("a:b"), file("a:b/c?.txt")],
        };
        let prepared = prepare_manifest(&manifest, true).unwrap();
        assert_eq!(prepared.entries[0].safe_path, "a_b");
        assert_eq!(prepared.entries[1].safe_path, "a_b/c_.txt");
    }

    #[test]
    fn collect_rejects_a_symlink() {
        let root = std::env::temp_dir().join(format!("lanclip-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("a.txt");
        fs::write(&source, b"hello").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&source, root.join("link")).unwrap();
            let paths = vec![root.join("link").to_string_lossy().into_owned()];
            assert!(collect_files(&paths).is_err());
        }
        let (manifest, sources) =
            collect_files(&[root.join("a.txt").to_string_lossy().into_owned()]).unwrap();
        assert_eq!(manifest.entries.len(), 1);
        assert_eq!(manifest.total_bytes(), 5);
        assert_eq!(sources.len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
