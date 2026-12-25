use lanclip_core::{ClipboardData, ClipboardSnapshot};
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
#[error("系统剪贴板操作失败：{0}")]
pub struct ClipboardError(pub String);

impl ClipboardError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

pub trait ClipboardBackend: Send {
    fn snapshot(&mut self) -> Result<ClipboardSnapshot, ClipboardError>;
    /// Writes inclusive text, returning the OS change sequence after the write.
    fn write_text(&mut self, text: &str) -> Result<u64, ClipboardError>;
    /// Writes file URLs pointing at already-committed files, returning the new sequence.
    fn write_files(&mut self, paths: &[PathBuf]) -> Result<u64, ClipboardError>;
}

pub fn create() -> Result<Box<dyn ClipboardBackend>, String> {
    #[cfg(target_os = "android")]
    {
        return Ok(Box::new(android_impl::AndroidClipboard::new()));
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(mac::MacClipboard))
    }
    #[cfg(windows)]
    {
        Ok(Box::new(windows_impl::WindowsClipboard))
    }
    #[cfg(all(not(target_os = "macos"), not(windows), not(target_os = "android")))]
    {
        Err("当前平台尚不支持系统剪贴板".into())
    }
}

#[cfg(target_os = "android")]
mod android_impl {
    use super::*;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    pub struct AndroidClipboard {
        last: ClipboardSnapshot,
    }

    impl AndroidClipboard {
        pub fn new() -> Self {
            Self {
                last: ClipboardSnapshot {
                    sequence: 0,
                    sensitive: false,
                    data: None,
                },
            }
        }
    }

    fn sequence_for(sensitive: bool, data: Option<&ClipboardData>) -> u64 {
        let mut hasher = DefaultHasher::new();
        sensitive.hash(&mut hasher);
        match data {
            None => 0u8.hash(&mut hasher),
            Some(ClipboardData::Text(text)) => {
                1u8.hash(&mut hasher);
                text.hash(&mut hasher);
            }
            Some(ClipboardData::Files(paths)) => {
                2u8.hash(&mut hasher);
                for path in paths {
                    path.hash(&mut hasher);
                }
            }
        }
        hasher.finish()
    }

    impl ClipboardBackend for AndroidClipboard {
        fn snapshot(&mut self) -> Result<ClipboardSnapshot, ClipboardError> {
            let Some(raw) =
                crate::android::clipboard_snapshot_json().map_err(ClipboardError::new)?
            else {
                // No window focus (or the clipboard is unreadable): keep the last known snapshot.
                // Returning an empty snapshot here would wrongly bump the local clipboard version.
                return Ok(self.last.clone());
            };
            let value: serde_json::Value =
                serde_json::from_str(&raw).map_err(|e| ClipboardError::new(e.to_string()))?;
            let sensitive = value
                .get("sensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let text = value
                .get("text")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let files: Vec<String> = value
                .get("files")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let data = if sensitive {
                None
            } else if !files.is_empty() {
                Some(ClipboardData::Files(files))
            } else {
                text.map(ClipboardData::Text)
            };
            let sequence = sequence_for(sensitive, data.as_ref());
            self.last = ClipboardSnapshot {
                sequence,
                sensitive,
                data,
            };
            Ok(self.last.clone())
        }

        fn write_text(&mut self, text: &str) -> Result<u64, ClipboardError> {
            crate::android::clipboard_write_text(text).map_err(ClipboardError::new)?;
            let data = ClipboardData::Text(text.to_string());
            let sequence = sequence_for(false, Some(&data));
            self.last = ClipboardSnapshot {
                sequence,
                sensitive: false,
                data: Some(data),
            };
            Ok(sequence)
        }

        fn write_files(&mut self, paths: &[PathBuf]) -> Result<u64, ClipboardError> {
            if paths.is_empty() {
                return Err(ClipboardError::new("没有可写入的文件"));
            }
            let list: Vec<String> = paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            crate::android::clipboard_write_files(&list).map_err(ClipboardError::new)?;
            let data = ClipboardData::Files(list);
            let sequence = sequence_for(false, Some(&data));
            self.last = ClipboardSnapshot {
                sequence,
                sensitive: false,
                data: Some(data),
            };
            Ok(sequence)
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypeString, NSPasteboardWriting,
    };
    use objc2_foundation::{NSArray, NSString, NSURL};

    pub struct MacClipboard;

    impl MacClipboard {
        fn sensitive(types: &[String]) -> bool {
            types.iter().any(|t| {
                matches!(
                    t.as_str(),
                    "org.nspasteboard.ConcealedType"
                        | "org.nspasteboard.TransientType"
                        | "org.nspasteboard.AutoGeneratedType"
                )
            })
        }
    }

    impl ClipboardBackend for MacClipboard {
        fn snapshot(&mut self) -> Result<ClipboardSnapshot, ClipboardError> {
            let pb = NSPasteboard::generalPasteboard();
            let sequence = pb.changeCount().max(0) as u64;
            let types: Vec<String> = pb
                .types()
                .map(|list| list.iter().map(|t| t.to_string()).collect())
                .unwrap_or_default();
            if Self::sensitive(&types) {
                return Ok(ClipboardSnapshot {
                    sequence,
                    sensitive: true,
                    data: None,
                });
            }
            let mut files = Vec::new();
            if let Some(items) = pb.pasteboardItems() {
                for item in items.iter() {
                    if let Some(value) = item.stringForType(unsafe { NSPasteboardTypeFileURL }) {
                        let raw = value.to_string();
                        if let Ok(url) = url::Url::parse(&raw) {
                            if let Ok(path) = url.to_file_path() {
                                files.push(path.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
            if !files.is_empty() {
                return Ok(ClipboardSnapshot {
                    sequence,
                    sensitive: false,
                    data: Some(ClipboardData::Files(files)),
                });
            }
            if let Some(value) = pb.stringForType(unsafe { NSPasteboardTypeString }) {
                return Ok(ClipboardSnapshot {
                    sequence,
                    sensitive: false,
                    data: Some(ClipboardData::Text(value.to_string())),
                });
            }
            Ok(ClipboardSnapshot {
                sequence,
                sensitive: false,
                data: None,
            })
        }

        fn write_text(&mut self, text: &str) -> Result<u64, ClipboardError> {
            let pb = NSPasteboard::generalPasteboard();
            let _ = pb.clearContents();
            let value = NSString::from_str(text);
            if !pb.setString_forType(&value, unsafe { NSPasteboardTypeString }) {
                return Err(ClipboardError::new("无法写入文本"));
            }
            Ok(pb.changeCount().max(0) as u64)
        }

        fn write_files(&mut self, paths: &[PathBuf]) -> Result<u64, ClipboardError> {
            if paths.is_empty() {
                return Err(ClipboardError::new("没有可写入的文件"));
            }
            let mut urls = Vec::with_capacity(paths.len());
            for path in paths {
                let name = NSString::from_str(&path.to_string_lossy());
                urls.push(NSURL::fileURLWithPath(&name));
            }
            let writers: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = urls
                .iter()
                .map(|url| ProtocolObject::from_ref(&**url))
                .collect();
            let list = NSArray::from_slice(&writers);
            let pb = NSPasteboard::generalPasteboard();
            let _ = pb.clearContents();
            if !pb.writeObjects(&list) {
                return Err(ClipboardError::new("Finder 不接受此文件列表"));
            }
            Ok(pb.changeCount().max(0) as u64)
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::{ptr, sync::OnceLock, thread, time::Duration};
    use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};

    const MAX_CLIPBOARD_BYTES: usize = 64 * 1024 * 1024;
    pub struct WindowsClipboard;

    struct OpenGuard;
    impl Drop for OpenGuard {
        fn drop(&mut self) {
            unsafe {
                CloseClipboard();
            }
        }
    }

    fn open() -> Result<OpenGuard, ClipboardError> {
        for _ in 0..25 {
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Ok(OpenGuard);
            }
            thread::sleep(Duration::from_millis(8));
        }
        Err(ClipboardError::new("剪贴板正被其他程序占用"))
    }

    fn wide(name: &str) -> Vec<u16> {
        name.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn registered(name: &str) -> u32 {
        static IDS: OnceLock<(u32, u32, u32)> = OnceLock::new();
        let ids = IDS.get_or_init(|| unsafe {
            (
                RegisterClipboardFormatW(
                    wide("ExcludeClipboardContentFromMonitorProcessing").as_ptr(),
                ),
                RegisterClipboardFormatW(wide("CanIncludeInClipboardHistory").as_ptr()),
                RegisterClipboardFormatW(wide("CanUploadToCloudClipboard").as_ptr()),
            )
        });
        match name {
            "exclude" => ids.0,
            "history" => ids.1,
            _ => ids.2,
        }
    }

    fn format_is_zero(format: u32) -> bool {
        if format == 0 || unsafe { IsClipboardFormatAvailable(format) } == 0 {
            return false;
        }
        unsafe {
            let handle = GetClipboardData(format);
            if handle.is_null() {
                return false;
            }
            let ptr = GlobalLock(handle as HGLOBAL) as *const u32;
            if ptr.is_null() {
                return false;
            }
            let value = ptr::read_unaligned(ptr);
            GlobalUnlock(handle as HGLOBAL);
            value == 0
        }
    }

    fn sensitive() -> bool {
        (unsafe { IsClipboardFormatAvailable(registered("exclude")) != 0 })
            || format_is_zero(registered("history"))
            || format_is_zero(registered("cloud"))
    }

    fn read_text() -> Option<String> {
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT as u32) };
        if handle.is_null() {
            return None;
        }
        unsafe {
            let size = GlobalSize(handle as HGLOBAL);
            if size == 0 || size > MAX_CLIPBOARD_BYTES {
                return None;
            }
            let ptr = GlobalLock(handle as HGLOBAL) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let len = size / 2;
            let units = std::slice::from_raw_parts(ptr, len);
            let end = units.iter().position(|u| *u == 0).unwrap_or(len);
            let value = String::from_utf16_lossy(&units[..end]);
            GlobalUnlock(handle as HGLOBAL);
            Some(value)
        }
    }

    fn read_files() -> Vec<String> {
        let handle = unsafe { GetClipboardData(CF_HDROP as u32) };
        if handle.is_null() {
            return Vec::new();
        }
        unsafe {
            let size = GlobalSize(handle as HGLOBAL);
            if size < 20 || size > MAX_CLIPBOARD_BYTES {
                return Vec::new();
            }
            let base = GlobalLock(handle as HGLOBAL) as *const u8;
            if base.is_null() {
                return Vec::new();
            }
            let mut out = Vec::new();
            let offset = ptr::read_unaligned(base as *const u32) as usize;
            let wide_flag = ptr::read_unaligned(base.add(16) as *const i32) != 0;
            if offset >= size {
                GlobalUnlock(handle as HGLOBAL);
                return out;
            }
            if wide_flag {
                let count = (size - offset) / 2;
                let units = std::slice::from_raw_parts(base.add(offset) as *const u16, count);
                let mut start = 0;
                let mut i = 0;
                while i < units.len() {
                    if units[i] == 0 {
                        if i == start {
                            break;
                        }
                        out.push(String::from_utf16_lossy(&units[start..i]));
                        start = i + 1;
                    }
                    i += 1;
                }
            } else {
                let slice = std::slice::from_raw_parts(base.add(offset), size - offset);
                for part in slice.split(|b| *b == 0) {
                    if part.is_empty() {
                        break;
                    }
                    out.push(String::from_utf8_lossy(part).into_owned());
                }
            }
            GlobalUnlock(handle as HGLOBAL);
            out
        }
    }

    fn alloc_and_set(
        format: u32,
        bytes: &[u8],
        drop_struct: Option<&DropData>,
    ) -> Result<(), ClipboardError> {
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if handle.is_null() {
                return Err(ClipboardError::new("无法分配剪贴板内存"));
            }
            let dest = GlobalLock(handle) as *mut u8;
            if dest.is_null() {
                GlobalFree(handle);
                return Err(ClipboardError::new("无法锁定剪贴板内存"));
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
            let _ = drop_struct;
            GlobalUnlock(handle);
            if EmptyClipboard() == 0 {
                GlobalFree(handle);
                return Err(ClipboardError::new("无法清空剪贴板"));
            }
            if SetClipboardData(format, handle).is_null() {
                GlobalFree(handle);
                return Err(ClipboardError::new("无法设置剪贴板数据"));
            }
            Ok(())
        }
    }

    /// Retained for clarity: DROPFILES is built directly into the allocation bytes.
    struct DropData;

    fn dropfiles_bytes(paths: &[PathBuf]) -> Vec<u8> {
        let mut wide_data = Vec::new();
        for path in paths {
            let text: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
            for unit in text {
                wide_data.extend_from_slice(&unit.to_le_bytes());
            }
            wide_data.extend_from_slice(&0u16.to_le_bytes());
        }
        wide_data.extend_from_slice(&0u16.to_le_bytes());
        let mut bytes = vec![0u8; 20];
        bytes[0..4].copy_from_slice(&20u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&1i32.to_le_bytes()); // fWide
        bytes.extend_from_slice(&wide_data);
        bytes
    }

    impl ClipboardBackend for WindowsClipboard {
        fn snapshot(&mut self) -> Result<ClipboardSnapshot, ClipboardError> {
            let sequence = unsafe { GetClipboardSequenceNumber() } as u64;
            let _guard = open()?;
            if sensitive() {
                return Ok(ClipboardSnapshot {
                    sequence,
                    sensitive: true,
                    data: None,
                });
            }
            let files = read_files();
            if !files.is_empty() {
                return Ok(ClipboardSnapshot {
                    sequence,
                    sensitive: false,
                    data: Some(ClipboardData::Files(files)),
                });
            }
            if let Some(text) = read_text() {
                return Ok(ClipboardSnapshot {
                    sequence,
                    sensitive: false,
                    data: Some(ClipboardData::Text(text)),
                });
            }
            Ok(ClipboardSnapshot {
                sequence,
                sensitive: false,
                data: None,
            })
        }

        fn write_text(&mut self, text: &str) -> Result<u64, ClipboardError> {
            let mut units: Vec<u16> = text.encode_utf16().collect();
            units.push(0);
            let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
            {
                let _guard = open()?;
                alloc_and_set(CF_UNICODETEXT as u32, &bytes, None)?;
            }
            Ok(unsafe { GetClipboardSequenceNumber() } as u64)
        }

        fn write_files(&mut self, paths: &[PathBuf]) -> Result<u64, ClipboardError> {
            let bytes = dropfiles_bytes(paths);
            {
                let _guard = open()?;
                alloc_and_set(CF_HDROP as u32, &bytes, None)?;
            }
            Ok(unsafe { GetClipboardSequenceNumber() } as u64)
        }
    }
}
