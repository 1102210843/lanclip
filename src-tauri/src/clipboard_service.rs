use lanclip_core::ClipboardSnapshot;
use lanclip_platform::clipboard::{self, ClipboardBackend};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use crate::runtime::RuntimeEvent;

enum Command {
    ReadNow(oneshot::Sender<Result<ClipboardSnapshot, String>>),
    WriteText(String, oneshot::Sender<Result<u64, String>>),
    WriteFiles(Vec<PathBuf>, oneshot::Sender<Result<u64, String>>),
}

#[derive(Clone)]
pub struct ClipboardService {
    tx: mpsc::Sender<Command>,
}

impl ClipboardService {
    pub fn start(events: UnboundedSender<RuntimeEvent>) -> Result<Self, String> {
        let backend = clipboard::create()?;
        let (tx, rx) = mpsc::channel::<Command>();
        thread::Builder::new()
            .name("lanclip-clipboard".into())
            .spawn(move || worker(backend, rx, events))
            .map_err(|e| format!("无法启动剪贴板线程：{e}"))?;
        Ok(Self { tx })
    }
    pub async fn read_now(&self) -> Result<ClipboardSnapshot, String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::ReadNow(tx))
            .map_err(|_| "剪贴板线程已停止".to_string())?;
        rx.await.map_err(|_| "剪贴板线程已停止".to_string())?
    }
    pub async fn write_text(&self, text: String) -> Result<u64, String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::WriteText(text, tx))
            .map_err(|_| "剪贴板线程已停止".to_string())?;
        rx.await.map_err(|_| "剪贴板线程已停止".to_string())?
    }
    pub async fn write_files(&self, paths: Vec<PathBuf>) -> Result<u64, String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::WriteFiles(paths, tx))
            .map_err(|_| "剪贴板线程已停止".to_string())?;
        rx.await.map_err(|_| "剪贴板线程已停止".to_string())?
    }
}

fn worker(
    mut backend: Box<dyn ClipboardBackend>,
    rx: mpsc::Receiver<Command>,
    events: UnboundedSender<RuntimeEvent>,
) {
    let mut last_sequence: Option<u64> = None;
    let mut own_write: Option<(u64, [u8; 32])> = None;
    let poll_interval = Duration::from_millis(250);
    let mut next_poll = Instant::now();
    loop {
        while let Ok(command) = rx.try_recv() {
            handle_command(&mut backend, &mut last_sequence, &mut own_write, command);
        }
        let now = Instant::now();
        if now >= next_poll {
            next_poll = now + poll_interval;
            if let Ok(snapshot) = backend.snapshot() {
                if last_sequence != Some(snapshot.sequence) {
                    last_sequence = Some(snapshot.sequence);
                    let fingerprint = fingerprint(&snapshot);
                    let suppress = own_write.as_ref().is_some_and(|(seq, expected)| {
                        *seq == snapshot.sequence && *expected == fingerprint
                    });
                    if suppress {
                        own_write = None;
                    } else {
                        own_write = None;
                        let _ = events.send(RuntimeEvent::ClipboardChanged(snapshot));
                    }
                }
            }
        }
        let wait = next_poll.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok(command) => {
                handle_command(&mut backend, &mut last_sequence, &mut own_write, command)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn handle_command(
    backend: &mut Box<dyn ClipboardBackend>,
    last_sequence: &mut Option<u64>,
    own_write: &mut Option<(u64, [u8; 32])>,
    command: Command,
) {
    match command {
        Command::ReadNow(reply) => {
            let result = backend.snapshot().map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        Command::WriteText(text, reply) => {
            let fingerprint = text_fingerprint(&text);
            let result = backend.write_text(&text).map_err(|e| e.to_string());
            if let Ok(sequence) = &result {
                *last_sequence = Some(*sequence);
                *own_write = Some((*sequence, fingerprint));
            }
            let _ = reply.send(result);
        }
        Command::WriteFiles(paths, reply) => {
            let fingerprint = files_fingerprint(&paths);
            let result = backend.write_files(&paths).map_err(|e| e.to_string());
            if let Ok(sequence) = &result {
                *last_sequence = Some(*sequence);
                *own_write = Some((*sequence, fingerprint));
            }
            let _ = reply.send(result);
        }
    }
}

/// Used only to identify the app's own write. It is never persisted or logged.
fn fingerprint(snapshot: &ClipboardSnapshot) -> [u8; 32] {
    match &snapshot.data {
        Some(lanclip_core::ClipboardData::Text(text)) => text_fingerprint(text),
        Some(lanclip_core::ClipboardData::Files(paths)) => {
            let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
            files_fingerprint(&paths)
        }
        None => {
            let mut h = Sha256::new();
            h.update(b"none");
            h.update([snapshot.sensitive as u8]);
            h.finalize().into()
        }
    }
}

fn text_fingerprint(text: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"text\0");
    h.update(text.as_bytes());
    h.finalize().into()
}

fn files_fingerprint(paths: &[PathBuf]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"files\0");
    for path in paths {
        let text = path.to_string_lossy();
        h.update((text.len() as u64).to_le_bytes());
        h.update(text.as_bytes());
    }
    h.finalize().into()
}
