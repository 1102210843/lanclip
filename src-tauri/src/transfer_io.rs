use lanclip_core::{
    files::{PreparedManifest, SourceEntry},
    model::{EventId, FileKind, FileManifest},
    protocol::WireMessage,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, watch},
};
use tokio_util::sync::CancellationToken;

use crate::runtime::RuntimeEvent;

const WINDOW_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug)]
pub enum InboundCommand {
    Chunk {
        index: u32,
        offset: u64,
        data: Vec<u8>,
    },
    End {
        index: u32,
        sha256: [u8; 32],
    },
    Complete,
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_incoming_writer(
    event_id: EventId,
    peer: lanclip_core::DeviceId,
    prepared: PreparedManifest,
    temp_root: PathBuf,
    final_dir: PathBuf,
    mut rx: mpsc::Receiver<InboundCommand>,
    cancel: CancellationToken,
    events: mpsc::UnboundedSender<RuntimeEvent>,
) {
    tokio::spawn(async move {
        let result = run_incoming(
            event_id, peer, &prepared, &temp_root, &final_dir, &mut rx, &cancel, &events,
        )
        .await;
        if let Err(error) = result {
            let _ = fs::remove_dir_all(&temp_root).await;
            if !cancel.is_cancelled() {
                let _ = events.send(RuntimeEvent::IncomingFailed {
                    peer,
                    event_id,
                    error,
                });
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn run_incoming(
    event_id: EventId,
    peer: lanclip_core::DeviceId,
    prepared: &PreparedManifest,
    temp_root: &Path,
    final_dir: &Path,
    rx: &mut mpsc::Receiver<InboundCommand>,
    cancel: &CancellationToken,
    events: &mpsc::UnboundedSender<RuntimeEvent>,
) -> Result<(), String> {
    fs::create_dir_all(temp_root)
        .await
        .map_err(|e| format!("无法创建临时目录：{e}"))?;
    for entry in &prepared.entries {
        if entry.kind == FileKind::Directory {
            fs::create_dir_all(temp_root.join(path_from_slash(&entry.safe_path)))
                .await
                .map_err(|e| format!("无法创建目录：{e}"))?;
        }
    }
    let by_index: HashMap<u32, &lanclip_core::files::PreparedEntry> = prepared
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| (i as u32, e))
        .collect();
    let mut open: Option<OpenFile> = None;
    let mut total_written: u64 = 0;
    let mut files_done: u32 = 0;
    loop {
        let command = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            command = rx.recv() => match command { Some(c) => c, None => return Ok(()) },
        };
        match command {
            InboundCommand::Chunk {
                index,
                offset,
                data,
            } => {
                let entry = by_index
                    .get(&index)
                    .ok_or_else(|| "文件块指向清单中不存在的位置".to_string())?;
                let expected_size = match entry.kind {
                    FileKind::File { size } => size,
                    _ => return Err("目录不能接收文件块".into()),
                };
                if open.as_ref().is_some_and(|file| file.index != index) {
                    return Err("文件块交错".into());
                }
                if open.is_none() {
                    open = Some(open_new_file(temp_root, entry, index, expected_size).await?);
                }
                let file = open.as_mut().expect("opened above");
                if offset != file.written {
                    return Err("文件块偏移不连续".into());
                }
                if file.written + data.len() as u64 > expected_size {
                    return Err("文件块超出声明大小".into());
                }
                file.file
                    .write_all(&data)
                    .await
                    .map_err(|e| format!("写入文件失败：{e}"))?;
                file.hasher.update(&data);
                file.written += data.len() as u64;
                total_written += data.len() as u64;
                let _ = events.send(RuntimeEvent::IncomingProgress {
                    peer,
                    event_id,
                    bytes: total_written,
                    files_done,
                });
            }
            InboundCommand::End { index, sha256 } => {
                let entry = by_index
                    .get(&index)
                    .ok_or_else(|| "文件结束指向未知项目".to_string())?;
                let expected_size = match entry.kind {
                    FileKind::File { size } => size,
                    _ => return Err("目录不能结束文件".into()),
                };
                if open.as_ref().is_some_and(|file| file.index != index) {
                    return Err("文件结束交错".into());
                }
                if open.is_none() {
                    if expected_size != 0 {
                        return Err("空文件结束但声明大小不为零".into());
                    }
                    open = Some(open_new_file(temp_root, entry, index, expected_size).await?);
                }
                let file = open.take().expect("opened above");
                if file.written != expected_size {
                    return Err("文件实际大小与清单不符".into());
                }
                file.file
                    .sync_all()
                    .await
                    .map_err(|e| format!("刷新文件失败：{e}"))?;
                drop(file.file);
                let actual: [u8; 32] = file.hasher.finalize().into();
                if actual != sha256 {
                    return Err("文件校验失败".into());
                }
                files_done += 1;
                let _ = events.send(RuntimeEvent::IncomingProgress {
                    peer,
                    event_id,
                    bytes: total_written,
                    files_done,
                });
            }
            InboundCommand::Complete => {
                if open.is_some() {
                    return Err("仍有文件未结束".into());
                }
                if files_done != prepared.file_count {
                    return Err("清单中的文件未全部接收".into());
                }
                if total_written != prepared.total_bytes {
                    return Err("接收字节数与清单不符".into());
                }
                let Some(parent) = final_dir.parent() else {
                    return Err("收件箱路径无效".into());
                };
                fs::create_dir_all(parent)
                    .await
                    .map_err(|e| format!("无法创建收件箱：{e}"))?;
                fs::rename(temp_root, final_dir)
                    .await
                    .map_err(|e| format!("无法提交接收批次：{e}"))?;
                let mut tops = HashSet::new();
                for entry in &prepared.entries {
                    if let Some(first) = entry.safe_path.split('/').next() {
                        tops.insert(first.to_string());
                    }
                }
                let mut clipboard_paths: Vec<PathBuf> =
                    tops.into_iter().map(|name| final_dir.join(name)).collect();
                clipboard_paths.sort();
                let _ = events.send(RuntimeEvent::IncomingReady {
                    peer,
                    event_id,
                    final_dir: final_dir.to_path_buf(),
                    clipboard_paths,
                });
                return Ok(());
            }
        }
    }
}

struct OpenFile {
    index: u32,
    file: fs::File,
    hasher: Sha256,
    written: u64,
}

async fn open_new_file(
    root: &Path,
    entry: &lanclip_core::files::PreparedEntry,
    index: u32,
    _size: u64,
) -> Result<OpenFile, String> {
    let path = root.join(path_from_slash(&entry.safe_path));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("无法创建文件目录：{e}"))?;
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await
        .map_err(|e| format!("无法创建接收文件：{e}"))?;
    Ok(OpenFile {
        index,
        file,
        hasher: Sha256::new(),
        written: 0,
    })
}

pub fn path_from_slash(value: &str) -> PathBuf {
    value.split('/').collect()
}

/// Streams committed received bytes. The watch value is the receiver's acknowledged byte count.
#[allow(clippy::too_many_arguments)]
pub fn stream_outgoing(
    event_id: EventId,
    peer: lanclip_core::DeviceId,
    manifest: FileManifest,
    sources: Vec<SourceEntry>,
    tx: mpsc::UnboundedSender<WireMessage>,
    cancel: CancellationToken,
    mut progress: watch::Receiver<u64>,
    events: mpsc::UnboundedSender<RuntimeEvent>,
) {
    tokio::spawn(async move {
        let result = run_outgoing(event_id, &manifest, &sources, &tx, &cancel, &mut progress).await;
        let _ = events.send(RuntimeEvent::OutgoingTaskFinished {
            peer,
            event_id,
            result,
        });
    });
}

async fn run_outgoing(
    event_id: EventId,
    manifest: &FileManifest,
    sources: &[SourceEntry],
    tx: &mpsc::UnboundedSender<WireMessage>,
    cancel: &CancellationToken,
    progress: &mut watch::Receiver<u64>,
) -> Result<(), String> {
    let by_index: HashMap<u32, &SourceEntry> = sources.iter().map(|s| (s.index, s)).collect();
    for (index, entry) in manifest.entries.iter().enumerate() {
        let FileKind::File { size } = entry.kind else {
            continue;
        };
        let index = index as u32;
        let source = by_index
            .get(&index)
            .ok_or_else(|| "本地源文件清单不完整".to_string())?;
        let mut file = fs::File::open(&source.source)
            .await
            .map_err(|_| "读取源文件失败".to_string())?;
        let before = file
            .metadata()
            .await
            .map_err(|_| "读取源文件信息失败".to_string())?;
        if before.len() != size || before.modified().ok() != source.modified {
            return Err("源文件在发送前已发生变化".into());
        }
        let mut hasher = Sha256::new();
        let mut offset: u64 = 0;
        while offset < size {
            while offset.saturating_sub(*progress.borrow()) >= WINDOW_BYTES {
                tokio::select! {
                    _ = cancel.cancelled() => return Ok(()),
                    changed = progress.changed() => { if changed.is_err() { return Err("传输已失效".into()); } },
                }
            }
            let read_len = std::cmp::min(16 * 1024, (size - offset) as usize);
            let mut data = vec![0u8; read_len];
            file.read_exact(&mut data)
                .await
                .map_err(|_| "源文件读取不完整".to_string())?;
            hasher.update(&data);
            let message = WireMessage::FileChunk {
                event_id,
                index,
                offset,
                data,
            };
            tx.send(message).map_err(|_| "连接已断开".to_string())?;
            offset += read_len as u64;
        }
        let mut extra = [0u8; 1];
        let grew = file
            .read(&mut extra)
            .await
            .map_err(|_| "检查源文件失败".to_string())?
            > 0;
        let after = file
            .metadata()
            .await
            .map_err(|_| "检查源文件失败".to_string())?;
        if grew || after.len() != size || after.modified().ok() != source.modified {
            return Err("源文件在读取期间发生变化".into());
        }
        let digest: [u8; 32] = hasher.finalize().into();
        tx.send(WireMessage::FileEnd {
            event_id,
            index,
            sha256: digest,
        })
        .map_err(|_| "连接已断开".to_string())?;
    }
    tx.send(WireMessage::FileComplete { event_id })
        .map_err(|_| "连接已断开".to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanclip_core::DeviceId;
    use std::time::Duration;

    async fn temp_root(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "lanclip-transfer-{name}-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        fs::create_dir_all(&path).await.unwrap();
        path
    }

    #[tokio::test]
    async fn incoming_writer_reconstructs_tree_and_commits_only_at_complete() {
        let inbox = temp_root("incoming").await;
        let (manifest, _) = lanclip_core::files::collect_files(&[{
            let source = inbox.join("src");
            tokio::fs::create_dir_all(source.join("folder/empty-dir"))
                .await
                .unwrap();
            tokio::fs::write(source.join("folder/a.txt"), b"hello")
                .await
                .unwrap();
            tokio::fs::write(source.join("folder/empty"), b"")
                .await
                .unwrap();
            source.to_string_lossy().into_owned()
        }])
        .unwrap();
        let prepared = lanclip_core::files::prepare_manifest(&manifest, true).unwrap();
        let temp = inbox.join(".incoming/one");
        let final_dir = inbox.join("batch");
        let (tx, rx) = mpsc::channel(16);
        let cancel = CancellationToken::new();
        let (events, mut event_rx) = mpsc::unbounded_channel();
        spawn_incoming_writer(
            [7; 16],
            DeviceId([9; 16]),
            prepared,
            temp.clone(),
            final_dir.clone(),
            rx,
            cancel.clone(),
            events,
        );
        let text_index = manifest
            .entries
            .iter()
            .position(|e| e.path.ends_with("a.txt"))
            .unwrap() as u32;
        let empty_index = manifest
            .entries
            .iter()
            .position(|e| e.path.ends_with("folder/empty"))
            .unwrap() as u32;
        tx.send(InboundCommand::Chunk {
            index: text_index,
            offset: 0,
            data: b"hello".to_vec(),
        })
        .await
        .unwrap();
        let text_hash: [u8; 32] = Sha256::digest(b"hello").into();
        tx.send(InboundCommand::End {
            index: text_index,
            sha256: text_hash,
        })
        .await
        .unwrap();
        tx.send(InboundCommand::End {
            index: empty_index,
            sha256: Sha256::digest([]).into(),
        })
        .await
        .unwrap();
        assert!(!final_dir.exists());
        tx.send(InboundCommand::Complete).await.unwrap();
        let mut ready = None;
        while let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_secs(2), event_rx.recv()).await
        {
            if let RuntimeEvent::IncomingReady {
                clipboard_paths,
                final_dir,
                ..
            } = event
            {
                ready = Some((final_dir, clipboard_paths));
                break;
            }
        }
        let (committed, paths) = ready.expect("writer should commit");
        assert_eq!(committed, final_dir);
        assert_eq!(
            fs::read(final_dir.join("src/folder/a.txt")).await.unwrap(),
            b"hello"
        );
        assert!(
            fs::metadata(final_dir.join("src/folder/empty"))
                .await
                .unwrap()
                .len()
                == 0
        );
        assert!(final_dir.join("src/folder/empty-dir").is_dir());
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0], final_dir.join("src"));
        fs::remove_dir_all(inbox).await.unwrap();
    }

    #[tokio::test]
    async fn outgoing_stream_respects_window_and_reconstructs_files() {
        let root = temp_root("outgoing").await;
        let source = root.join("src");
        tokio::fs::create_dir_all(source.join("empty-dir"))
            .await
            .unwrap();
        let mut payload = vec![0u8; 600 * 1024];
        for (i, b) in payload.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        tokio::fs::write(source.join("big.bin"), &payload)
            .await
            .unwrap();
        tokio::fs::write(source.join("zero.txt"), b"")
            .await
            .unwrap();
        let (manifest, sources) =
            lanclip_core::files::collect_files(&[source.to_string_lossy().into_owned()]).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let (ack, receiver) = watch::channel(0u64);
        let (events, mut event_rx) = mpsc::unbounded_channel();
        stream_outgoing(
            [3; 16],
            DeviceId([5; 16]),
            manifest.clone(),
            sources,
            tx,
            cancel,
            receiver,
            events,
        );
        let mut received = vec![0u8; 600 * 1024];
        let mut zero_hash_ok = false;
        loop {
            let message = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            match message {
                WireMessage::FileChunk {
                    index,
                    offset,
                    data,
                    ..
                } => {
                    let entry = &manifest.entries[index as usize];
                    assert!(entry.path.ends_with("big.bin"));
                    received[offset as usize..offset as usize + data.len()].copy_from_slice(&data);
                    ack.send(offset + data.len() as u64).unwrap();
                }
                WireMessage::FileEnd { index, sha256, .. } => {
                    if manifest.entries[index as usize].path.ends_with("zero.txt") {
                        zero_hash_ok = sha256 == <[u8; 32]>::from(Sha256::digest([]));
                    } else {
                        assert_eq!(sha256, <[u8; 32]>::from(Sha256::digest(&received)));
                    }
                }
                WireMessage::FileComplete { .. } => break,
                _ => panic!("unexpected outgoing message"),
            }
        }
        let finished = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            finished,
            RuntimeEvent::OutgoingTaskFinished { result: Ok(()), .. }
        ));
        assert_eq!(received, payload);
        assert!(zero_hash_ok);
        fs::remove_dir_all(root).await.unwrap();
    }
}
