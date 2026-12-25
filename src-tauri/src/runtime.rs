use lanclip_core::{
    files::{self, PreparedManifest, SourceEntry},
    inbox::{plan_cleanup, BatchRecord, CleanupPlan, InboxIndex},
    model::*,
    progress::*,
    protocol::*,
    DEFAULT_PORT, MAX_TEXT_BYTES, PROTOCOL_VERSION,
};
use lanclip_platform::{
    config::{self, AppConfig},
    discovery::{
        self, BroadcastDiscovery, DiscoveredService, Discovery, DiscoveryEvent, DiscoverySource,
    },
    net::{self, Prelude},
    network::{self, LocalNetworkPermission, NetworkReport},
    pairing::{self, PairOutcome},
    secrets::SecretStore,
    session::{self, EstablishedSession},
};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(target_os = "android")]
use tauri::Manager;
use tauri::{AppHandle, Emitter};
#[cfg(desktop)]
use tauri_plugin_autostart::ManagerExt;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    clipboard_service::ClipboardService,
    snapshot::*,
    transfer_io::{self, InboundCommand},
};

pub const STATE_EVENT: &str = "lanclip-state";
const TICK: Duration = Duration::from_millis(250);
const PAIR_TTL: Duration = Duration::from_secs(120);
const DIAL_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CLIPBOARD_HISTORY: usize = 50;
const MAX_CLIPBOARD_HISTORY_BYTES: usize = 512 * 1024;
static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

pub(crate) enum RuntimeEvent {
    ClipboardChanged(ClipboardSnapshot),
    DiscoveryFound(DiscoveredService),
    DiscoveryLost {
        fullname: String,
        source: DiscoverySource,
    },
    DiscoveryUnavailable(String),
    BroadcastUnavailable(String),
    PairIncoming {
        stream: TcpStream,
        address: SocketAddr,
    },
    SessionIncoming {
        stream: TcpStream,
        address: SocketAddr,
        claimed: DeviceId,
    },
    PairApprovalRequired {
        attempt: u64,
        info: PairRequestInfo,
        decision: oneshot::Sender<bool>,
    },
    PairIncomingFailed {
        attempt: u64,
    },
    PairFinished {
        attempt: u64,
        result: Result<PairOutcome, String>,
    },
    DialFinished {
        peer: DeviceId,
        error: Option<String>,
    },
    Connected {
        peer: DeviceId,
        conn_id: u64,
        writer: mpsc::UnboundedSender<WireMessage>,
        cancel: CancellationToken,
        name: String,
        address: SocketAddr,
    },
    Message {
        peer: DeviceId,
        conn_id: u64,
        message: WireMessage,
    },
    Disconnected {
        peer: DeviceId,
        conn_id: u64,
    },
    LocalFilesPrepared {
        version: Version,
        event_id: EventId,
        result: Result<(FileManifest, Vec<SourceEntry>), String>,
        target: Option<DeviceId>,
    },
    IncomingProgress {
        peer: DeviceId,
        event_id: EventId,
        bytes: u64,
        files_done: u32,
    },
    IncomingReady {
        peer: DeviceId,
        event_id: EventId,
        final_dir: PathBuf,
        clipboard_paths: Vec<PathBuf>,
    },
    IncomingFailed {
        peer: DeviceId,
        event_id: EventId,
        error: String,
    },
    OutgoingTaskFinished {
        peer: DeviceId,
        event_id: EventId,
        result: Result<(), String>,
    },
    NetworkChecked(NetworkReport),
    Ui {
        command: UiCommand,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

#[derive(Clone)]
pub struct RuntimeHandle {
    tx: mpsc::UnboundedSender<RuntimeEvent>,
    snapshot: Arc<Mutex<AppSnapshot>>,
}

impl RuntimeHandle {
    pub fn snapshot(&self) -> AppSnapshot {
        self.snapshot.lock().expect("snapshot lock").clone()
    }
    pub async fn command(&self, command: UiCommand) -> Result<(), String> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeEvent::Ui { command, reply })
            .map_err(|_| "后台服务已停止".to_string())?;
        response.await.map_err(|_| "后台服务已停止".to_string())?
    }
    #[cfg(desktop)]
    pub fn notify(&self, command: UiCommand) {
        let (reply, _) = oneshot::channel();
        let _ = self.tx.send(RuntimeEvent::Ui { command, reply });
    }
}

struct ConnHandle {
    conn_id: u64,
    writer: mpsc::UnboundedSender<WireMessage>,
    cancel: CancellationToken,
}

struct OutPeer {
    transfer_id: String,
    phase: TransferPhase,
    accepted: bool,
    task_started: bool,
    bytes_done: u64,
    files_done: u32,
    cancel: CancellationToken,
    acknowledged: Option<watch::Sender<u64>>,
}

struct Outgoing {
    event_id: EventId,
    manifest: FileManifest,
    sources: Arc<Vec<SourceEntry>>,
    peers: HashMap<DeviceId, OutPeer>,
}

struct Incoming {
    event_id: EventId,
    version: Version,
    peer: DeviceId,
    transfer_id: String,
    prepared: PreparedManifest,
    temp_root: PathBuf,
    commands: mpsc::Sender<InboundCommand>,
    cancel: CancellationToken,
    phase: TransferPhase,
    bytes_done: u64,
    files_done: u32,
    next_entry: usize,
    current: Option<IncomingCurrent>,
}

struct IncomingCurrent {
    index: u32,
    expected_size: u64,
    offset: u64,
}

#[derive(Clone)]
struct ClipboardHistoryEntry {
    id: u64,
    data: ClipboardData,
    source: String,
    at_ms: u64,
    version: Option<Version>,
}

enum PairingUi {
    Offering {
        attempt: u64,
        code: String,
        expires: Instant,
    },
    Waiting {
        message: String,
        expires: Instant,
    },
    Approval {
        request: PairRequestInfo,
        decision: Option<oneshot::Sender<bool>>,
        expires: Instant,
    },
    Failed {
        message: String,
    },
}

struct Runtime {
    app: AppHandle,
    handle: RuntimeHandle,
    events: mpsc::UnboundedSender<RuntimeEvent>,
    clipboard: ClipboardService,
    secret_store: SecretStore,
    config: AppConfig,
    config_path: PathBuf,
    identity: lanclip_core::crypto::DeviceIdentity,
    peers: HashMap<DeviceId, PeerRecord>,
    psks: HashMap<DeviceId, [u8; 32]>,
    connections: HashMap<DeviceId, ConnHandle>,
    dialing: HashSet<DeviceId>,
    next_dial: HashMap<DeviceId, Instant>,
    dial_attempts: HashMap<DeviceId, u32>,
    paused: bool,
    autostart: bool,
    port: u16,
    addresses: Vec<String>,
    nearby: HashMap<(String, DiscoverySource), DiscoveredService>,
    mdns_available: bool,
    mdns_error: Option<String>,
    broadcast_available: bool,
    broadcast_error: Option<String>,
    epoch: Epoch,
    counter: u64,
    current_version: Option<Version>,
    clipboard_initialized: bool,
    clipboard_content: Option<ClipboardData>,
    clipboard_history: Vec<ClipboardHistoryEntry>,
    clipboard_history_next_id: u64,
    activity: Option<ActivityView>,
    pairing_attempt: u64,
    pairing: Option<PairingUi>,
    incoming: Option<Incoming>,
    outgoing: Option<Outgoing>,
    pending_text: HashMap<(DeviceId, EventId), Version>,
    pair_failures: u32,
    inbox_used_bytes: u64,
    last_inbox_scan: Instant,
    inbox_index: InboxIndex,
    last_cleanup_at: Instant,
    network_report: Option<NetworkReport>,
    network_check_inflight: bool,
    last_network_check_at: Instant,
    network_checked_at_ms: Option<u64>,
    local_network_permission: LocalNetworkPermission,
    last_published: Option<String>,
    dirty: bool,
}

fn is_duplicate_clipboard_copy(
    previous: Option<&ClipboardData>,
    snapshot: &ClipboardSnapshot,
) -> bool {
    !snapshot.sensitive
        && snapshot
            .data
            .as_ref()
            .is_some_and(|data| previous == Some(data))
}

fn clipboard_data_available(data: &ClipboardData) -> bool {
    match data {
        ClipboardData::Text(_) => true,
        ClipboardData::Files(paths) => {
            !paths.is_empty() && paths.iter().all(|path| std::path::Path::new(path).exists())
        }
    }
}

fn clipboard_history_cost(data: &ClipboardData) -> usize {
    match data {
        ClipboardData::Text(text) => text.len(),
        ClipboardData::Files(paths) => paths.iter().map(String::len).sum(),
    }
}

fn clipboard_preview(data: &ClipboardData) -> (&'static str, String) {
    match data {
        ClipboardData::Text(text) => {
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut preview: String = flat.chars().take(360).collect();
            if flat.chars().count() > 360 {
                preview.push('…');
            }
            if preview.is_empty() {
                preview = "（空白文本）".into();
            }
            ("text", preview)
        }
        ClipboardData::Files(paths) => {
            let names: Vec<String> = paths
                .iter()
                .map(|path| {
                    std::path::Path::new(path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| path.clone())
                })
                .collect();
            let mut preview = names
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ");
            if names.len() > 4 {
                preview.push_str(&format!(" 等 {} 项", names.len()));
            }
            ("files", preview)
        }
    }
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "android") {
        "android"
    } else {
        "desktop"
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn transfer_id(direction: &str, event_id: EventId, peer: DeviceId) -> String {
    format!("{direction}:{}:{peer}", hex::encode(event_id))
}

fn bind_listeners() -> Result<(Vec<std::net::TcpListener>, u16), String> {
    let v4 = std::net::TcpListener::bind(("0.0.0.0", DEFAULT_PORT))
        .or_else(|_| std::net::TcpListener::bind(("0.0.0.0", 0)))
        .map_err(|e| format!("无法监听局域网端口：{e}"))?;
    let port = v4.local_addr().map_err(|e| e.to_string())?.port();
    v4.set_nonblocking(true).map_err(|e| e.to_string())?;
    let mut listeners = vec![v4];
    if let Ok(v6) = std::net::TcpListener::bind(("::", port)) {
        if v6.set_nonblocking(true).is_ok() {
            listeners.push(v6);
        }
    }
    Ok((listeners, port))
}

fn initial_snapshot(
    config: &AppConfig,
    identity: &lanclip_core::crypto::DeviceIdentity,
    port: u16,
    addresses: Vec<String>,
    autostart: bool,
) -> AppSnapshot {
    AppSnapshot {
        device: DeviceView {
            name: config.clean_device_name(),
            id: identity.id().to_hex(),
            fingerprint: identity.fingerprint(),
        },
        paused: false,
        autostart,
        inbox_dir: config.inbox_dir.clone(),
        inbox_used_bytes: 0,
        inbox_quota_bytes: config.inbox_quota_bytes,
        retention_days: config.retention_days,
        addresses,
        port,
        mdns_available: true,
        peers: Vec::new(),
        nearby: Vec::new(),
        transfers: Vec::new(),
        progress: ProgressSummary::default(),
        pairing: None,
        activity: None,
        clipboard_history: Vec::new(),
        language: config::normalize_language(&config.language).to_string(),
        platform: platform_name().into(),
        network_check: NetworkCheckView::checking(),
        fatal_error: None,
    }
}

pub fn start(app: AppHandle) -> Result<RuntimeHandle, String> {
    #[cfg(target_os = "android")]
    if let Ok(root) = app.path().app_data_dir() {
        // Tauri's Android app_data_dir is the app's dataDir (the parent of
        // filesDir and cacheDir). FileProvider's <files-path> maps filesDir,
        // so keep the config + Inbox under dataDir/files.
        config::set_app_data_root(root.join("files"));
    }
    let config_path = config::config_path();
    let mut config = config::load_or_create(&config_path)?;
    config::ensure_inbox(&config.inbox_path())?;
    let _ = config::cleanup_incoming_temps(&config.inbox_path());
    let secret_store = SecretStore::new();
    let identity = secret_store.load_or_create_identity()?;
    let mut peers = HashMap::new();
    let mut psks = HashMap::new();
    for peer in config.peers.drain(..) {
        if peer.id == identity.id() {
            continue;
        }
        match secret_store.load_peer_psk(peer.id) {
            Ok(Some(psk)) => {
                psks.insert(peer.id, psk);
                peers.insert(peer.id, peer);
            }
            Ok(None) => {
                let _ = secret_store.delete_peer_psk(peer.id);
            }
            Err(_) => {
                return Err("无法读取系统钥匙串中的配对密钥".into());
            }
        }
    }
    let (listeners, port) = bind_listeners()?;
    network::request_local_network_permission();
    let local_network_permission = network::local_network_permission_status();
    let addresses = discovery::local_endpoints(port);
    let autostart = {
        #[cfg(desktop)]
        {
            app.autolaunch().is_enabled().unwrap_or(false)
        }
        #[cfg(mobile)]
        {
            false
        }
    };
    let (events, rx) = mpsc::unbounded_channel();
    let clipboard = ClipboardService::start(events.clone())?;
    let snapshot = initial_snapshot(&config, &identity, port, addresses.clone(), autostart);
    let shared = Arc::new(Mutex::new(snapshot));
    let handle = RuntimeHandle {
        tx: events.clone(),
        snapshot: shared,
    };
    let inbox_used_bytes = config::inbox_bytes(&config.inbox_path());
    let inbox_index = config::load_inbox_index(&config.inbox_path());
    let _ = config::save_inbox_index(&config.inbox_path(), &inbox_index);
    let last_cleanup_at = Instant::now()
        .checked_sub(Duration::from_secs(60))
        .unwrap_or_else(Instant::now);
    let last_network_check_at = Instant::now()
        .checked_sub(Duration::from_secs(30))
        .unwrap_or_else(Instant::now);
    let mut runtime = Runtime {
        app,
        handle: handle.clone(),
        events,
        clipboard,
        secret_store,
        config,
        config_path,
        identity,
        peers,
        psks,
        connections: HashMap::new(),
        dialing: HashSet::new(),
        next_dial: HashMap::new(),
        dial_attempts: HashMap::new(),
        paused: false,
        autostart,
        port,
        addresses,
        nearby: HashMap::new(),
        mdns_available: true,
        mdns_error: None,
        broadcast_available: true,
        broadcast_error: None,
        epoch: random_epoch(),
        counter: 0,
        current_version: None,
        clipboard_initialized: false,
        clipboard_content: None,
        clipboard_history: Vec::new(),
        clipboard_history_next_id: 1,
        activity: None,
        pairing_attempt: 0,
        pairing: None,
        incoming: None,
        outgoing: None,
        pending_text: HashMap::new(),
        pair_failures: 0,
        inbox_used_bytes,
        last_inbox_scan: Instant::now(),
        inbox_index,
        last_cleanup_at,
        network_report: None,
        network_check_inflight: false,
        last_network_check_at,
        network_checked_at_ms: None,
        local_network_permission,
        last_published: None,
        dirty: true,
    };
    runtime.persist_config()?;
    tauri::async_runtime::spawn(async move {
        runtime.run(listeners, rx).await;
    });
    Ok(handle)
}

impl Runtime {
    fn persist_config(&mut self) -> Result<(), String> {
        self.config.peers = self.peers.values().cloned().collect();
        self.config.peers.sort_by(|a, b| a.id.cmp(&b.id));
        config::save(&self.config_path, &self.config)
    }
    fn set_activity(&mut self, summary: impl Into<String>, detail: Option<String>, success: bool) {
        self.activity = Some(ActivityView {
            summary: summary.into(),
            detail,
            success,
            at_ms: now_ms(),
        });
        self.dirty = true;
    }
    fn peer_name(&self, peer: DeviceId) -> String {
        self.peers
            .get(&peer)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "已移除的设备".into())
    }
    fn current_transfers(&self) -> Vec<TransferView> {
        let mut views = Vec::new();
        if let Some(out) = &self.outgoing {
            for (peer, state) in &out.peers {
                views.push(TransferView {
                    id: state.transfer_id.clone(),
                    peer_id: *peer,
                    peer_name: self.peer_name(*peer),
                    direction: TransferDirection::Send,
                    phase: state.phase,
                    bytes_total: out.manifest.total_bytes(),
                    bytes_done: state.bytes_done,
                    files_total: out.manifest.file_count(),
                    files_done: state.files_done,
                });
            }
        }
        if let Some(incoming) = &self.incoming {
            views.push(TransferView {
                id: incoming.transfer_id.clone(),
                peer_id: incoming.peer,
                peer_name: self.peer_name(incoming.peer),
                direction: TransferDirection::Receive,
                phase: incoming.phase,
                bytes_total: incoming.prepared.total_bytes,
                bytes_done: incoming.bytes_done,
                files_total: incoming.prepared.file_count,
                files_done: incoming.files_done,
            });
        }
        views.sort_by(|a, b| a.id.cmp(&b.id));
        views
    }
    fn pair_view(&self) -> Option<PairingView> {
        match self.pairing.as_ref()? {
            PairingUi::Offering { code, expires, .. } => Some(PairingView {
                stage: PairingStage::Offering,
                code: Some(code.clone()),
                addresses: self.addresses.clone(),
                expires_in_secs: expires.saturating_duration_since(Instant::now()).as_secs(),
                request: None,
                message: None,
            }),
            PairingUi::Waiting { message, expires } => Some(PairingView {
                stage: PairingStage::Waiting,
                code: None,
                addresses: Vec::new(),
                expires_in_secs: expires.saturating_duration_since(Instant::now()).as_secs(),
                request: None,
                message: Some(message.clone()),
            }),
            PairingUi::Approval {
                request, expires, ..
            } => Some(PairingView {
                stage: PairingStage::Approval,
                code: None,
                addresses: Vec::new(),
                expires_in_secs: expires.saturating_duration_since(Instant::now()).as_secs(),
                request: Some(request.clone()),
                message: None,
            }),
            PairingUi::Failed { message } => Some(PairingView {
                stage: PairingStage::Failed,
                code: None,
                addresses: Vec::new(),
                expires_in_secs: 0,
                request: None,
                message: Some(message.clone()),
            }),
        }
    }
    fn network_view(&self) -> NetworkCheckView {
        let Some(report) = &self.network_report else {
            return NetworkCheckView::checking();
        };
        let mut items = Vec::new();
        if report.lan_interfaces.is_empty() {
            items.push(NetworkCheckItem {
                id: "lan".into(), label: "局域网连接".into(), status: "error".into(),
                detail: "未检测到可用的 IPv4 局域网接口。请连接 Wi-Fi 或网线，确认不是仅连接了 VPN / 虚拟网卡，然后重新检查。".into(),
            });
        } else {
            let list: Vec<String> = report
                .lan_interfaces
                .iter()
                .map(|i| format!("{} ({})", i.address, i.name))
                .collect();
            items.push(NetworkCheckItem {
                id: "lan".into(),
                label: "局域网连接".into(),
                status: "ok".into(),
                detail: format!("检测到本机局域网地址：{}", list.join("、")),
            });
        }
        if self.port == DEFAULT_PORT {
            items.push(NetworkCheckItem {
                id: "listener".into(),
                label: "TCP 监听".into(),
                status: "ok".into(),
                detail: format!("端口 {} 已监听（IPv4 可用时也监听 IPv6）。", self.port),
            });
        } else {
            items.push(NetworkCheckItem {
                id: "listener".into(),
                label: "TCP 监听".into(),
                status: "info".into(),
                detail: format!(
                    "默认端口 {} 被占用，已改用端口 {}；配对页会显示这个地址。",
                    DEFAULT_PORT, self.port
                ),
            });
        }
        if self.mdns_available || self.broadcast_available {
            let detail = match (self.mdns_available, self.broadcast_available) {
                (true, true) => {
                    "mDNS 与局域网 UDP 广播自动发现均已启动；附近设备会显示在“添加设备”中。"
                }
                (true, false) => "mDNS 服务已启动（UDP 广播备用不可用，不影响发现）。",
                (false, true) => "mDNS 不可用，已启用局域网 UDP 广播自动发现作为备用。",
                (false, false) => unreachable!(),
            };
            items.push(NetworkCheckItem {
                id: "mdns".into(),
                label: "自动发现".into(),
                status: "ok".into(),
                detail: detail.into(),
            });
        } else {
            let mdns = self
                .mdns_error
                .clone()
                .unwrap_or_else(|| "mDNS 未能启动".into());
            let broadcast = self
                .broadcast_error
                .clone()
                .unwrap_or_else(|| "UDP 广播未能启动".into());
            items.push(NetworkCheckItem {
                id: "mdns".into(), label: "自动发现".into(), status: "error".into(),
                detail: format!("{mdns}；{broadcast}。请检查防火墙是否允许局域网 UDP 5353 / 45874，或手动输入 IP:端口 配对。"),
            });
        }
        if let Some(firewall) = &report.firewall {
            items.push(NetworkCheckItem {
                id: "permission".into(),
                label: "Windows 防火墙".into(),
                status: firewall.status.clone(),
                detail: firewall.summary.clone(),
            });
        } else if cfg!(target_os = "android") {
            items.push(NetworkCheckItem {
                id: "permission".into(),
                label: "Android 系统".into(),
                status: "info".into(),
                detail: "Android 仅在 LanClip 位于前台并拥有输入焦点时读取其他 App 的新复制内容；后台仍可接收已配对设备的内容。前台服务负责保持连接，系统或厂商可能限制长时间后台运行。".into(),
            });
        } else if cfg!(target_os = "macos") {
            let (status, detail) = match self.local_network_permission {
                LocalNetworkPermission::Allowed => ("ok", "本地网络访问已获授权，系统允许 LanClip 浏览附近设备。"),
                LocalNetworkPermission::DeniedOrUnavailable => ("warn", "未获得本地网络权限，或当前网络不可用。请点“打开网络设置”→ 隐私与安全性 → 本地网络，允许 LanClip，然后点“重新检查”。"),
                LocalNetworkPermission::Requesting | LocalNetworkPermission::NotApplicable => ("info", "已通过系统网络接口自动发起本地网络授权请求，请在弹窗中点击“允许”。如果没有弹窗且发现不到设备，请从系统设置中手动允许 LanClip。"),
            };
            items.push(NetworkCheckItem {
                id: "permission".into(),
                label: "本地网络权限".into(),
                status: status.into(),
                detail: detail.into(),
            });
        } else {
            items.push(NetworkCheckItem {
                id: "permission".into(), label: "系统权限".into(), status: "info".into(),
                detail: "应用启动时会请求系统网络访问；如果防火墙提示曾被拒绝，请在系统防火墙设置中允许 LanClip。".into(),
            });
        }
        let has_error = items.iter().any(|item| item.status == "error");
        let has_warning = items.iter().any(|item| item.status == "warn");
        NetworkCheckView {
            status: if has_error || has_warning {
                "attention".into()
            } else {
                "ready".into()
            },
            summary: if has_error {
                "网络环境需要处理".into()
            } else if has_warning {
                "网络环境可能受限".into()
            } else {
                "网络环境就绪".into()
            },
            items,
            checked_at_ms: self.network_checked_at_ms,
            can_open_settings: !cfg!(target_os = "android"),
        }
    }

    fn snapshot(&self) -> AppSnapshot {
        let mut peers: Vec<PeerView> = self
            .peers
            .values()
            .map(|peer| PeerView {
                id: peer.id.to_hex(),
                name: peer.name.clone(),
                fingerprint: peer
                    .public_key_bytes()
                    .map(|p| lanclip_core::crypto::fingerprint(&p))
                    .unwrap_or_default(),
                addresses: peer.addresses.clone(),
                enabled: peer.enabled,
                online: self.connections.contains_key(&peer.id),
            })
            .collect();
        peers.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.id.cmp(&b.id))
        });
        let mut grouped: HashMap<String, NearbyView> = HashMap::new();
        for service in self.nearby.values() {
            let entry = grouped
                .entry(service.fullname.clone())
                .or_insert_with(|| NearbyView {
                    fullname: service.fullname.clone(),
                    name: service.name.clone(),
                    endpoints: Vec::new(),
                    compatible: false,
                });
            if !service.name.trim().is_empty() {
                entry.name = service.name.clone();
            }
            entry.compatible |= service.protocol == PROTOCOL_VERSION;
            for endpoint in &service.endpoints {
                if !entry.endpoints.contains(endpoint) {
                    entry.endpoints.push(endpoint.clone());
                }
            }
        }
        let mut nearby: Vec<NearbyView> = grouped.into_values().collect();
        for view in &mut nearby {
            view.endpoints.sort();
            view.endpoints.dedup();
        }
        nearby.sort_by(|a, b| a.name.cmp(&b.name).then(a.fullname.cmp(&b.fullname)));
        let transfers = self.current_transfers();
        AppSnapshot {
            device: DeviceView {
                name: self.config.clean_device_name(),
                id: self.identity.id().to_hex(),
                fingerprint: self.identity.fingerprint(),
            },
            paused: self.paused,
            autostart: self.autostart,
            inbox_dir: self.config.inbox_dir.clone(),
            inbox_used_bytes: self.inbox_used_bytes,
            inbox_quota_bytes: self.config.inbox_quota_bytes,
            retention_days: self.config.retention_days,
            addresses: self.addresses.clone(),
            port: self.port,
            mdns_available: self.mdns_available,
            peers,
            nearby,
            progress: summarize(&transfers),
            transfers,
            pairing: self.pair_view(),
            activity: self.activity.clone(),
            clipboard_history: self.clipboard_history_view(),
            language: config::normalize_language(&self.config.language).to_string(),
            platform: platform_name().into(),
            network_check: self.network_view(),
            fatal_error: None,
        }
    }
    fn publish(&mut self, force: bool) {
        if !self.dirty && !force {
            return;
        }
        let snapshot = self.snapshot();
        if let Ok(json) = serde_json::to_string(&snapshot) {
            if self.last_published.as_deref() == Some(json.as_str()) && !force {
                self.dirty = false;
                return;
            }
            self.last_published = Some(json);
        }
        *self.handle.snapshot.lock().expect("snapshot lock") = snapshot.clone();
        let _ = self.app.emit(STATE_EVENT, &snapshot);
        #[cfg(desktop)]
        crate::tray::update(&self.app, &snapshot);
        self.dirty = false;
    }
    fn send_wire(&mut self, peer: DeviceId, message: WireMessage) {
        let failed = match self.connections.get(&peer) {
            Some(conn) => conn.writer.send(message).is_err(),
            None => true,
        };
        if failed {
            if let Some(conn) = self.connections.remove(&peer) {
                conn.cancel.cancel();
            }
        }
    }
    fn connected_eligible_peers(
        &self,
        target: Option<DeviceId>,
        include_paused: bool,
    ) -> Vec<DeviceId> {
        let mut ids = Vec::new();
        for (peer, record) in &self.peers {
            if !record.enabled || !self.connections.contains_key(peer) {
                continue;
            }
            if let Some(only) = target {
                if only != *peer {
                    continue;
                }
            }
            if self.paused && !include_paused && target.is_none() {
                continue;
            }
            ids.push(*peer);
        }
        ids.sort();
        ids
    }
}
impl Runtime {
    async fn run(
        mut self,
        std_listeners: Vec<std::net::TcpListener>,
        mut rx: mpsc::UnboundedReceiver<RuntimeEvent>,
    ) {
        for std_listener in std_listeners {
            match TcpListener::from_std(std_listener) {
                Ok(listener) => spawn_accept_loop(listener, self.events.clone()),
                Err(error) => {
                    self.mdns_available = false;
                    self.mdns_error = Some(format!("监听地址失败：{error}"));
                }
            }
        }
        let discovery_instance = discovery::new_instance_name();
        spawn_discovery(
            self.config.clean_device_name(),
            self.port,
            discovery_instance.clone(),
            self.events.clone(),
        );
        spawn_broadcast_discovery(
            self.config.clean_device_name(),
            self.port,
            discovery_instance,
            self.events.clone(),
        );
        let mut ticker = tokio::time::interval(TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => self.tick().await,
                event = rx.recv() => match event {
                    Some(event) => self.handle(event).await,
                    None => break,
                },
            }
        }
    }

    async fn tick(&mut self) {
        let now = Instant::now();
        let mut expire = false;
        if let Some(
            PairingUi::Offering { expires, .. }
            | PairingUi::Waiting { expires, .. }
            | PairingUi::Approval { expires, .. },
        ) = self.pairing.as_ref()
        {
            if *expires <= now {
                expire = true;
            }
        }
        if expire {
            if let Some(PairingUi::Approval {
                decision: Some(decision),
                ..
            }) = self.pairing.take()
            {
                let _ = decision.send(false);
            } else {
                self.pairing = None;
            }
            self.pairing_attempt = self.pairing_attempt.wrapping_add(1);
            self.set_activity("配对请求已过期", None, false);
            self.dirty = true;
        }
        if self.last_inbox_scan.elapsed() >= Duration::from_secs(5) {
            self.last_inbox_scan = Instant::now();
            let used = config::inbox_bytes(&self.config.inbox_path());
            if used != self.inbox_used_bytes {
                self.inbox_used_bytes = used;
                self.dirty = true;
            }
        }
        if self.last_cleanup_at.elapsed() >= Duration::from_secs(60) {
            self.last_cleanup_at = Instant::now();
            self.cleanup_inbox(0, false).await;
        }
        let permission = network::local_network_permission_status();
        if permission != self.local_network_permission {
            self.local_network_permission = permission;
            self.dirty = true;
        }
        if !self.network_check_inflight
            && self.last_network_check_at.elapsed() >= Duration::from_secs(30)
        {
            self.last_network_check_at = Instant::now();
            self.network_check_inflight = true;
            let events = self.events.clone();
            tokio::task::spawn_blocking(move || {
                let report = network::inspect();
                let _ = events.send(RuntimeEvent::NetworkChecked(report));
            });
        }
        self.try_dials();
        self.publish(false);
    }

    async fn handle(&mut self, event: RuntimeEvent) {
        match event {
            RuntimeEvent::ClipboardChanged(snapshot) => self.handle_local_snapshot(snapshot).await,
            RuntimeEvent::DiscoveryFound(service) => {
                match service.source {
                    DiscoverySource::Mdns => {
                        self.mdns_available = true;
                        self.mdns_error = None;
                    }
                    DiscoverySource::Broadcast => {
                        self.broadcast_available = true;
                        self.broadcast_error = None;
                    }
                }
                let compatible = service.protocol == PROTOCOL_VERSION;
                self.nearby
                    .insert((service.fullname.clone(), service.source), service);
                if compatible {
                    for value in self.next_dial.values_mut() {
                        *value = Instant::now();
                    }
                }
                self.dirty = true;
            }
            RuntimeEvent::DiscoveryLost { fullname, source } => {
                self.nearby.remove(&(fullname, source));
                self.dirty = true;
            }
            RuntimeEvent::DiscoveryUnavailable(message) => {
                self.mdns_available = false;
                self.mdns_error = Some(message);
                self.dirty = true;
            }
            RuntimeEvent::BroadcastUnavailable(message) => {
                self.broadcast_available = false;
                self.broadcast_error = Some(message);
                self.dirty = true;
            }
            RuntimeEvent::PairIncoming { stream, address } => {
                self.handle_pair_incoming(stream, address)
            }
            RuntimeEvent::SessionIncoming {
                stream,
                address,
                claimed,
            } => self.handle_session_incoming(stream, address, claimed),
            RuntimeEvent::PairApprovalRequired {
                attempt,
                info,
                decision,
            } => {
                let allowed = matches!(&self.pairing, Some(PairingUi::Offering { attempt: active, expires, .. }) if *active == attempt && *expires > Instant::now());
                if allowed {
                    let expires = match &self.pairing {
                        Some(PairingUi::Offering { expires, .. }) => *expires,
                        _ => Instant::now() + PAIR_TTL,
                    };
                    self.pairing = Some(PairingUi::Approval {
                        request: info,
                        decision: Some(decision),
                        expires,
                    });
                    self.dirty = true;
                } else {
                    let _ = decision.send(false);
                }
            }
            RuntimeEvent::PairIncomingFailed { attempt } => {
                if matches!(&self.pairing, Some(PairingUi::Offering { attempt: active, .. }) if *active == attempt)
                {
                    self.pair_failures = self.pair_failures.saturating_add(1);
                    if self.pair_failures >= 5 {
                        self.cancel_pairing_decision(false);
                        self.pairing_attempt = self.pairing_attempt.wrapping_add(1);
                        self.set_activity("配对码验证失败次数过多，已失效", None, false);
                    }
                    self.dirty = true;
                }
            }
            RuntimeEvent::PairFinished { attempt, result } => self.finish_pairing(attempt, result),
            RuntimeEvent::DialFinished { peer, error } => {
                self.dialing.remove(&peer);
                if let Some(message) = error {
                    let attempts = *self.dial_attempts.get(&peer).unwrap_or(&0);
                    let exponent = attempts.min(5);
                    let seconds = (1u64 << exponent).min(30);
                    let jitter = rand::random::<u64>() % 1000;
                    self.next_dial.insert(
                        peer,
                        Instant::now() + Duration::from_millis(seconds * 1000 + jitter),
                    );
                    self.dial_attempts.insert(peer, attempts.saturating_add(1));
                    let _ = message;
                }
            }
            RuntimeEvent::Connected {
                peer,
                conn_id,
                writer,
                cancel,
                name,
                address,
            } => self.handle_connected(peer, conn_id, writer, cancel, name, address),
            RuntimeEvent::Message {
                peer,
                conn_id,
                message,
            } => self.handle_message(peer, conn_id, message).await,
            RuntimeEvent::Disconnected { peer, conn_id } => self.handle_disconnected(peer, conn_id),
            RuntimeEvent::LocalFilesPrepared {
                version,
                event_id,
                result,
                target,
            } => self.handle_local_files_prepared(version, event_id, result, target),
            RuntimeEvent::IncomingProgress {
                peer,
                event_id,
                bytes,
                files_done,
            } => self.handle_incoming_progress(peer, event_id, bytes, files_done),
            RuntimeEvent::IncomingReady {
                peer,
                event_id,
                final_dir,
                clipboard_paths,
            } => {
                self.handle_incoming_ready(peer, event_id, final_dir, clipboard_paths)
                    .await
            }
            RuntimeEvent::IncomingFailed {
                peer,
                event_id,
                error,
            } => self.handle_incoming_failed(peer, event_id, error),
            RuntimeEvent::OutgoingTaskFinished {
                peer,
                event_id,
                result,
            } => self.handle_outgoing_task_finished(peer, event_id, result),
            RuntimeEvent::NetworkChecked(report) => {
                self.network_report = Some(report);
                self.network_check_inflight = false;
                self.network_checked_at_ms = Some(now_ms());
                self.last_network_check_at = Instant::now();
                self.dirty = true;
            }
            RuntimeEvent::Ui { command, reply } => {
                let result = self.handle_ui(command).await;
                let _ = reply.send(result);
            }
        }
    }

    fn handle_disconnected(&mut self, peer: DeviceId, conn_id: u64) {
        if self
            .connections
            .get(&peer)
            .is_some_and(|c| c.conn_id == conn_id)
        {
            if let Some(conn) = self.connections.remove(&peer) {
                conn.cancel.cancel();
            }
            self.cancel_outgoing_for_peer(peer, false, CancelReason::Disconnected);
            self.cancel_incoming_if_from(peer, false, CancelReason::Disconnected, None);
            self.next_dial
                .insert(peer, Instant::now() + Duration::from_secs(1));
            self.dirty = true;
        }
    }

    fn handle_connected(
        &mut self,
        peer: DeviceId,
        conn_id: u64,
        writer: mpsc::UnboundedSender<WireMessage>,
        cancel: CancellationToken,
        name: String,
        address: SocketAddr,
    ) {
        if !self.peers.get(&peer).is_some_and(|p| p.enabled) {
            cancel.cancel();
            return;
        }
        if let Some(old) = self.connections.insert(
            peer,
            ConnHandle {
                conn_id,
                writer,
                cancel,
            },
        ) {
            old.cancel.cancel();
        }
        self.dialing.remove(&peer);
        self.dial_attempts.remove(&peer);
        self.next_dial.remove(&peer);
        let address_string = address.to_string();
        if let Some(record) = self.peers.get_mut(&peer) {
            let trimmed: String = name
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect::<String>()
                .trim()
                .to_string();
            if !trimmed.is_empty() && record.name != trimmed {
                record.name = trimmed;
            }
            if !record.addresses.contains(&address_string) {
                record.addresses.insert(0, address_string);
                record.addresses.truncate(8);
            }
        }
        let _ = self.persist_config();
        self.dirty = true;
    }

    fn handle_pair_incoming(&mut self, stream: TcpStream, address: SocketAddr) {
        let Some(PairingUi::Offering {
            attempt,
            code,
            expires,
            ..
        }) = self.pairing.as_ref()
        else {
            return;
        };
        if *expires <= Instant::now() {
            return;
        }
        let attempt = *attempt;
        let code = code.clone();
        let own_public = *self.identity.public_bytes();
        let own_name = self.config.clean_device_name();
        let events = self.events.clone();
        tokio::spawn(async move {
            let result = timeout(
                Duration::from_secs(8),
                pairing::pair_accept(stream, own_public, &own_name, &code, address.to_string()),
            )
            .await;
            let Ok(result) = result else {
                return;
            };
            let responder = match result {
                Ok(responder) => responder,
                Err(pairing::PairingError::Authentication) => {
                    let _ = events.send(RuntimeEvent::PairIncomingFailed { attempt });
                    return;
                }
                Err(_) => return,
            };
            let info = responder.info();
            let (decision, answer) = oneshot::channel();
            if events
                .send(RuntimeEvent::PairApprovalRequired {
                    attempt,
                    info,
                    decision,
                })
                .is_err()
            {
                return;
            }
            let accepted = answer.await.unwrap_or(false);
            let outcome = responder.decide(accepted).await;
            let result = outcome.map_err(|error| error.to_string());
            let _ = events.send(RuntimeEvent::PairFinished { attempt, result });
        });
    }

    fn handle_session_incoming(
        &mut self,
        stream: TcpStream,
        address: SocketAddr,
        claimed: DeviceId,
    ) {
        let Some(peer) = self.peers.get(&claimed).cloned() else {
            return;
        };
        if !peer.enabled {
            return;
        }
        let Some(psk) = self.psks.get(&claimed).copied() else {
            return;
        };
        let identity = self.identity.clone();
        let own_name = self.config.clean_device_name();
        let events = self.events.clone();
        tokio::spawn(async move {
            let result = timeout(
                DIAL_HANDSHAKE_TIMEOUT,
                session::accept_session(stream, &identity, &own_name, &peer, &psk),
            )
            .await;
            if let Ok(Ok(established)) = result {
                let actual_address = established.peer_address.unwrap_or(address);
                let conn_id = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
                let handle = spawn_connection_tasks(events.clone(), claimed, established, conn_id);
                let _ = events.send(RuntimeEvent::Connected {
                    peer: claimed,
                    conn_id,
                    writer: handle.writer,
                    cancel: handle.cancel,
                    name: handle.name,
                    address: actual_address,
                });
            }
        });
    }

    fn handle_ui_pairing_begin(&mut self) {
        self.addresses = discovery::local_endpoints(self.port);
        self.cancel_pairing_decision(false);
        self.pairing_attempt = self.pairing_attempt.wrapping_add(1);
        let attempt = self.pairing_attempt;
        let code = generate_pairing_code();
        self.pair_failures = 0;
        self.pairing = Some(PairingUi::Offering {
            attempt,
            code,
            expires: Instant::now() + PAIR_TTL,
        });
        self.set_activity("等待另一台设备输入配对码", None, true);
        self.dirty = true;
    }

    fn cancel_pairing_decision(&mut self, accept: bool) {
        if let Some(PairingUi::Approval {
            decision: Some(decision),
            ..
        }) = self.pairing.take()
        {
            let _ = decision.send(accept);
        } else {
            self.pairing = None;
        }
    }

    fn submit_pairing(&mut self, address: String, raw_code: String) -> Result<(), String> {
        let address = address.trim().to_string();
        if address.is_empty() {
            return Err("请输入对方显示的 IP:端口".into());
        }
        let code = normalize_pairing_code(&raw_code)
            .ok_or_else(|| "配对码应为 8 位字母和数字".to_string())?;
        self.cancel_pairing_decision(false);
        self.pairing_attempt = self.pairing_attempt.wrapping_add(1);
        let attempt = self.pairing_attempt;
        self.pairing = Some(PairingUi::Waiting {
            message: "正在连接对方…".into(),
            expires: Instant::now() + Duration::from_secs(150),
        });
        let events = self.events.clone();
        let own_public = *self.identity.public_bytes();
        let own_name = self.config.clean_device_name();
        tokio::spawn(async move {
            let result: Result<PairOutcome, String> = async {
                let stream = timeout(Duration::from_secs(8), TcpStream::connect(&address))
                    .await
                    .map_err(|_| "连接对方超时".to_string())?
                    .map_err(|_| "无法连接到该地址".to_string())?;
                let _ = stream.set_nodelay(true);
                timeout(
                    Duration::from_secs(140),
                    pairing::pair_dial(stream, own_public, &own_name, &code, address.clone()),
                )
                .await
                .map_err(|_| "等待对方确认超时".to_string())?
                .map_err(|error| error.to_string())
            }
            .await;
            let _ = events.send(RuntimeEvent::PairFinished { attempt, result });
        });
        self.dirty = true;
        Ok(())
    }

    fn finish_pairing(&mut self, attempt: u64, result: Result<PairOutcome, String>) {
        if attempt != self.pairing_attempt {
            return;
        }
        match result {
            Err(message) => {
                if matches!(self.pairing, Some(PairingUi::Offering { .. })) {
                    return;
                }
                self.pairing = Some(PairingUi::Failed {
                    message: message.clone(),
                });
                self.set_activity("配对失败", Some(message), false);
            }
            Ok(outcome) => {
                if self
                    .secret_store
                    .store_peer_psk(outcome.peer_id, &outcome.psk)
                    .is_err()
                {
                    self.pairing = Some(PairingUi::Failed {
                        message: "无法将配对密钥写入系统钥匙串".into(),
                    });
                    return;
                }
                if let Some(old) = self.connections.remove(&outcome.peer_id) {
                    old.cancel.cancel();
                }
                self.cancel_outgoing_for_peer(outcome.peer_id, false, CancelReason::Unpaired);
                self.cancel_incoming_if_from(outcome.peer_id, false, CancelReason::Unpaired, None);
                let record = PeerRecord {
                    id: outcome.peer_id,
                    name: outcome.name.clone(),
                    public_key: hex::encode(outcome.public_key),
                    addresses: vec![outcome.address.clone()],
                    enabled: true,
                    paired_at: now_ms(),
                };
                self.psks.insert(outcome.peer_id, outcome.psk);
                self.peers.insert(outcome.peer_id, record);
                self.next_dial.remove(&outcome.peer_id);
                self.dial_attempts.remove(&outcome.peer_id);
                let _ = self.persist_config();
                self.pairing = None;
                self.pairing_attempt = self.pairing_attempt.wrapping_add(1);
                self.set_activity(format!("已与 {} 配对", outcome.name), None, true);
            }
        }
        self.dirty = true;
    }

    fn remove_peer_trust(&mut self, peer: DeviceId, notify: bool, announce: bool) {
        if notify {
            self.send_wire(peer, WireMessage::Unpair);
        }
        let closing = self.connections.remove(&peer);
        self.cancel_outgoing_for_peer(peer, false, CancelReason::Unpaired);
        self.cancel_incoming_if_from(peer, false, CancelReason::Unpaired, None);
        self.peers.remove(&peer);
        self.psks.remove(&peer);
        self.dialing.remove(&peer);
        self.next_dial.remove(&peer);
        self.dial_attempts.remove(&peer);
        let _ = self.secret_store.delete_peer_psk(peer);
        let _ = self.persist_config();
        if let Some(conn) = closing {
            if notify {
                delay_close(conn);
            } else {
                conn.cancel.cancel();
            }
        }
        if announce {
            self.set_activity("已解除配对", None, true);
        }
        self.dirty = true;
    }
}
impl Runtime {
    fn bump_local_intent(&mut self) -> Version {
        self.counter = self.counter.saturating_add(1);
        let version = Version {
            epoch: self.epoch,
            counter: self.counter,
            device: self.identity.id(),
        };
        self.current_version = Some(version);
        version
    }

    fn try_dials(&mut self) {
        let local_id = self.identity.id();
        let now = Instant::now();
        let nearby_addresses: Vec<String> = self
            .nearby
            .values()
            .filter(|s| s.protocol == PROTOCOL_VERSION)
            .flat_map(|s| s.endpoints.clone())
            .collect();
        let candidates_peers: Vec<DeviceId> = self.peers.keys().copied().collect();
        for peer_id in candidates_peers {
            let Some(peer) = self.peers.get(&peer_id).cloned() else {
                continue;
            };
            if !peer.enabled
                || local_id >= peer_id
                || self.connections.contains_key(&peer_id)
                || self.dialing.contains(&peer_id)
            {
                continue;
            }
            if self.next_dial.get(&peer_id).is_some_and(|next| *next > now) {
                continue;
            }
            let Some(psk) = self.psks.get(&peer_id).copied() else {
                continue;
            };
            let mut seen = HashSet::new();
            let mut candidates: Vec<String> = Vec::new();
            for address in peer.addresses.iter().chain(nearby_addresses.iter()) {
                if seen.insert(address.clone()) && candidates.len() < 16 {
                    candidates.push(address.clone());
                }
            }
            if candidates.is_empty() {
                continue;
            }
            self.dialing.insert(peer_id);
            let events = self.events.clone();
            let identity = self.identity.clone();
            let own_name = self.config.clean_device_name();
            tokio::spawn(async move {
                let mut last_error = "无法连接到设备".to_string();
                for address in candidates {
                    let connect =
                        timeout(Duration::from_secs(5), TcpStream::connect(&address)).await;
                    let Ok(Ok(stream)) = connect else {
                        last_error = "连接超时".into();
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    let handshake = timeout(
                        DIAL_HANDSHAKE_TIMEOUT,
                        session::dial_session(stream, &identity, &own_name, &peer, &psk),
                    )
                    .await;
                    match handshake {
                        Ok(Ok(established)) => {
                            let actual_address = established.peer_address.unwrap_or_else(|| {
                                address
                                    .parse()
                                    .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)))
                            });
                            let conn_id = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
                            let connection = spawn_connection_tasks(
                                events.clone(),
                                peer_id,
                                established,
                                conn_id,
                            );
                            let _ = events.send(RuntimeEvent::Connected {
                                peer: peer_id,
                                conn_id,
                                writer: connection.writer,
                                cancel: connection.cancel,
                                name: connection.name,
                                address: actual_address,
                            });
                            return;
                        }
                        Ok(Err(error)) => last_error = format!("身份验证或协议失败：{error}"),
                        Err(_) => last_error = "会话握手超时".into(),
                    }
                }
                let _ = events.send(RuntimeEvent::DialFinished {
                    peer: peer_id,
                    error: Some(last_error),
                });
            });
        }
    }

    fn cancel_outgoing_all(&mut self, notify: bool, reason: CancelReason) {
        let Some(outgoing) = self.outgoing.take() else {
            return;
        };
        for (peer, state) in outgoing.peers {
            state.cancel.cancel();
            if notify {
                self.send_wire(
                    peer,
                    WireMessage::Cancel {
                        event_id: outgoing.event_id,
                        reason,
                    },
                );
            }
        }
        self.dirty = true;
    }

    fn cancel_outgoing_for_peer(&mut self, peer: DeviceId, notify: bool, reason: CancelReason) {
        let (event_id, remove_empty) = {
            let Some(outgoing) = self.outgoing.as_mut() else {
                return;
            };
            let Some(state) = outgoing.peers.remove(&peer) else {
                return;
            };
            state.cancel.cancel();
            (outgoing.event_id, outgoing.peers.is_empty())
        };
        if notify {
            self.send_wire(peer, WireMessage::Cancel { event_id, reason });
        }
        if remove_empty {
            self.outgoing = None;
        }
        self.dirty = true;
    }

    /// Removes the active incoming transfer and cleans its temporary directory.
    fn drop_incoming(
        &mut self,
        cancel_to_sender: Option<CancelReason>,
        ack: Option<(AckStatus, Option<String>)>,
    ) {
        let Some(incoming) = self.incoming.take() else {
            return;
        };
        incoming.cancel.cancel();
        spawn_cleanup(incoming.temp_root);
        if let Some(reason) = cancel_to_sender {
            self.send_wire(
                incoming.peer,
                WireMessage::Cancel {
                    event_id: incoming.event_id,
                    reason,
                },
            );
        }
        if let Some((status, detail)) = ack {
            self.send_wire(
                incoming.peer,
                WireMessage::Ack {
                    event_id: incoming.event_id,
                    status,
                    detail,
                },
            );
        }
        self.dirty = true;
    }

    fn cancel_incoming_if_from(
        &mut self,
        peer: DeviceId,
        notify: bool,
        reason: CancelReason,
        ack: Option<AckStatus>,
    ) {
        if self.incoming.as_ref().is_some_and(|i| i.peer == peer) {
            self.drop_incoming(
                if notify { Some(reason) } else { None },
                ack.map(|status| (status, None)),
            );
        }
    }

    fn send_ack(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        status: AckStatus,
        detail: Option<String>,
    ) {
        self.send_wire(
            peer,
            WireMessage::Ack {
                event_id,
                status,
                detail,
            },
        );
    }

    fn newest_candidate(&self) -> Option<Version> {
        match (&self.current_version, &self.incoming) {
            (Some(current), Some(incoming)) => Some((*current).max(incoming.version)),
            (Some(current), None) => Some(*current),
            (None, Some(incoming)) => Some(incoming.version),
            (None, None) => None,
        }
    }

    fn clipboard_history_view(&self) -> Vec<ClipboardHistoryView> {
        self.clipboard_history
            .iter()
            .map(|entry| {
                let (kind, preview) = clipboard_preview(&entry.data);
                ClipboardHistoryView {
                    id: entry.id,
                    kind: kind.into(),
                    preview,
                    source: entry.source.clone(),
                    at_ms: entry.at_ms,
                    is_current: self.current_version == entry.version,
                    available: clipboard_data_available(&entry.data),
                }
            })
            .collect()
    }

    /// Keeps at most 50 session-only entries within a small text budget. A repeated
    /// copy moves the existing content to the top instead of creating a duplicate.
    fn remember_clipboard(
        &mut self,
        data: ClipboardData,
        source: String,
        version: Option<Version>,
    ) {
        let empty = match &data {
            ClipboardData::Text(text) => text.is_empty(),
            ClipboardData::Files(paths) => paths.is_empty(),
        };
        let cost = clipboard_history_cost(&data);
        if empty || cost > MAX_CLIPBOARD_HISTORY_BYTES {
            return;
        }
        self.clipboard_history.retain(|entry| entry.data != data);
        let id = self.clipboard_history_next_id;
        self.clipboard_history_next_id = self.clipboard_history_next_id.wrapping_add(1).max(1);
        self.clipboard_history.insert(
            0,
            ClipboardHistoryEntry {
                id,
                data,
                source,
                at_ms: now_ms(),
                version,
            },
        );
        let mut total = 0usize;
        let mut keep = 0usize;
        for entry in &self.clipboard_history {
            if keep >= MAX_CLIPBOARD_HISTORY {
                break;
            }
            let entry_cost = clipboard_history_cost(&entry.data);
            if keep > 0 && total + entry_cost > MAX_CLIPBOARD_HISTORY_BYTES {
                break;
            }
            total += entry_cost;
            keep += 1;
        }
        self.clipboard_history.truncate(keep);
        self.dirty = true;
    }

    fn remember_snapshot(
        &mut self,
        snapshot: &ClipboardSnapshot,
        source: String,
        version: Option<Version>,
    ) {
        if snapshot.sensitive {
            return;
        }
        if let Some(data) = snapshot.data.clone() {
            self.remember_clipboard(data, source, version);
        }
    }

    async fn handle_local_snapshot(&mut self, snapshot: ClipboardSnapshot) {
        if !self.clipboard_initialized {
            self.clipboard_initialized = true;
            self.clipboard_content = if snapshot.sensitive {
                None
            } else {
                snapshot.data.clone()
            };
            self.remember_snapshot(&snapshot, "本机".into(), None);
            return;
        }
        // Copying exactly the current clipboard content again should only refresh
        // its recency in the list. It is not a new network event and must not cancel
        // an in-flight transfer.
        if is_duplicate_clipboard_copy(self.clipboard_content.as_ref(), &snapshot) {
            self.remember_snapshot(&snapshot, "本机".into(), self.current_version);
            self.set_activity("剪贴板内容未变化，未重复发送", None, true);
            return;
        }
        self.begin_local_intent(snapshot).await;
    }

    async fn begin_local_intent(&mut self, snapshot: ClipboardSnapshot) {
        self.clipboard_content = if snapshot.sensitive {
            None
        } else {
            snapshot.data.clone()
        };
        let version = self.bump_local_intent();
        self.remember_snapshot(&snapshot, "本机".into(), Some(version));
        self.cancel_outgoing_all(true, CancelReason::Superseded);
        self.drop_incoming(Some(CancelReason::Superseded), None);
        if self.paused {
            self.set_activity("同步已暂停，本次复制未发送", None, false);
            return;
        }
        if let Err(message) = self.dispatch_snapshot(snapshot, version, None, false) {
            self.set_activity("本次复制未共享", Some(message), false);
        }
    }

    async fn use_clipboard_history_entry(&mut self, id: u64) -> Result<(), String> {
        let Some(data) = self
            .clipboard_history
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.data.clone())
        else {
            return Err("这条剪贴板记录已不存在".into());
        };
        if !clipboard_data_available(&data) {
            self.set_activity(
                "无法使用这条文件记录",
                Some("文件已被移动或删除".into()),
                false,
            );
            return Err("文件已被移动或删除".into());
        }
        let write = match &data {
            ClipboardData::Text(text) => self.clipboard.write_text(text.clone()).await,
            ClipboardData::Files(paths) => {
                self.clipboard
                    .write_files(paths.iter().map(PathBuf::from).collect())
                    .await
            }
        };
        if let Err(error) = write {
            self.set_activity("无法写入本机剪贴板", Some(error.clone()), false);
            return Err(error);
        }
        self.handle_local_snapshot(ClipboardSnapshot {
            sequence: 0,
            sensitive: false,
            data: Some(data),
        })
        .await;
        Ok(())
    }

    fn dispatch_snapshot(
        &mut self,
        snapshot: ClipboardSnapshot,
        version: Version,
        target: Option<DeviceId>,
        manual: bool,
    ) -> Result<(), String> {
        if snapshot.sensitive {
            return Err("敏感或临时剪贴板内容不会共享".into());
        }
        let peers = self.connected_eligible_peers(target, true);
        let Some(data) = snapshot.data else {
            return Err("此内容类型不支持共享（仅纯文本和文件）".into());
        };
        match data {
            ClipboardData::Text(text) => {
                if text.is_empty() {
                    return Err("剪贴板文本为空，未共享".into());
                }
                if text.len() > MAX_TEXT_BYTES {
                    return Err("文本超过 256 KiB 上限，未共享".into());
                }
                if peers.is_empty() {
                    return Err("没有在线的已启用设备，未发送".into());
                }
                let event_id = random_event_id();
                for peer in &peers {
                    self.pending_text.insert((*peer, event_id), version);
                    self.send_wire(
                        *peer,
                        WireMessage::Text {
                            event_id,
                            version,
                            text: text.clone(),
                        },
                    );
                }
                self.set_activity(format!("正在同步文本到 {} 台设备", peers.len()), None, true);
                Ok(())
            }
            ClipboardData::Files(paths) => {
                if paths.is_empty() {
                    return Err("剪贴板没有文件".into());
                }
                if peers.is_empty() {
                    return Err("没有在线的已启用设备，未发送".into());
                }
                let event_id = random_event_id();
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let result = files::collect_files(&paths).map_err(|error| error.to_string());
                    let _ = events.send(RuntimeEvent::LocalFilesPrepared {
                        version,
                        event_id,
                        result,
                        target,
                    });
                });
                if manual {
                    self.set_activity("正在准备所选文件…", None, true);
                }
                Ok(())
            }
        }
    }

    fn handle_local_files_prepared(
        &mut self,
        version: Version,
        event_id: EventId,
        result: Result<(FileManifest, Vec<SourceEntry>), String>,
        target: Option<DeviceId>,
    ) {
        if self.current_version != Some(version) {
            return;
        }
        let (manifest, sources) = match result {
            Ok(value) => value,
            Err(message) => {
                self.set_activity("无法共享文件", Some(message), false);
                return;
            }
        };
        let peers = self.connected_eligible_peers(target, true);
        if peers.is_empty() {
            self.set_activity("文件未发送：没有在线的已启用设备", None, false);
            return;
        }
        let total = manifest.total_bytes();
        let file_count = manifest.file_count();
        let sources = Arc::new(sources);
        let mut out = Outgoing {
            event_id,
            manifest,
            sources,
            peers: HashMap::new(),
        };
        for peer in peers {
            let cancel = CancellationToken::new();
            out.peers.insert(
                peer,
                OutPeer {
                    transfer_id: transfer_id("out", event_id, peer),
                    phase: TransferPhase::Preparing,
                    accepted: false,
                    task_started: false,
                    bytes_done: 0,
                    files_done: 0,
                    cancel,
                    acknowledged: None,
                },
            );
        }
        self.outgoing = Some(out);
        let peer_ids: Vec<DeviceId> = self
            .outgoing
            .as_ref()
            .unwrap()
            .peers
            .keys()
            .copied()
            .collect();
        for peer in peer_ids {
            let offer = WireMessage::FileOffer {
                event_id,
                version,
                manifest: self.outgoing.as_ref().unwrap().manifest.clone(),
            };
            self.send_wire(peer, offer);
        }
        self.set_activity(
            format!("正在发送 {} 个文件（{}）", file_count, format_bytes(total)),
            None,
            true,
        );
    }

    async fn handle_ui(&mut self, command: UiCommand) -> Result<(), String> {
        match command {
            UiCommand::GetState => Ok(()),
            UiCommand::BeginPairing => {
                self.handle_ui_pairing_begin();
                Ok(())
            }
            UiCommand::CancelPairing => {
                self.cancel_pairing_decision(false);
                self.pairing_attempt = self.pairing_attempt.wrapping_add(1);
                self.set_activity("已取消配对", None, true);
                self.dirty = true;
                Ok(())
            }
            UiCommand::SubmitPairing { address, code } => self.submit_pairing(address, code),
            UiCommand::RespondPairing { accept } => self.respond_pairing(accept),
            UiCommand::SetPaused { paused } => {
                if self.paused != paused {
                    self.paused = paused;
                    if paused {
                        self.cancel_outgoing_all(true, CancelReason::Paused);
                        self.drop_incoming(
                            Some(CancelReason::Paused),
                            Some((AckStatus::Paused, None)),
                        );
                        self.set_activity("自动同步已暂停", None, true);
                    } else {
                        self.set_activity("自动同步已继续", None, true);
                    }
                }
                self.dirty = true;
                Ok(())
            }
            UiCommand::SetPeerEnabled { peer, enabled } => {
                let peer = peer
                    .parse::<DeviceId>()
                    .map_err(|_| "设备标识无效".to_string())?;
                let Some(record) = self.peers.get_mut(&peer) else {
                    return Err("找不到该设备".into());
                };
                record.enabled = enabled;
                if !enabled {
                    self.cancel_outgoing_for_peer(peer, true, CancelReason::Disabled);
                    self.cancel_incoming_if_from(
                        peer,
                        true,
                        CancelReason::Disabled,
                        Some(AckStatus::Paused),
                    );
                    if let Some(conn) = self.connections.remove(&peer) {
                        delay_close(conn);
                    }
                }
                self.next_dial.remove(&peer);
                self.dial_attempts.remove(&peer);
                let _ = self.persist_config();
                self.set_activity(
                    if enabled {
                        "已启用此设备"
                    } else {
                        "已停用此设备"
                    },
                    None,
                    true,
                );
                self.dirty = true;
                Ok(())
            }
            UiCommand::Unpair { peer } => {
                let peer = peer
                    .parse::<DeviceId>()
                    .map_err(|_| "设备标识无效".to_string())?;
                if !self.peers.contains_key(&peer) {
                    return Err("找不到该设备".into());
                }
                self.remove_peer_trust(peer, true, true);
                Ok(())
            }
            UiCommand::SendCurrent { peer } => {
                let peer = peer
                    .parse::<DeviceId>()
                    .map_err(|_| "设备标识无效".to_string())?;
                if !self.peers.get(&peer).is_some_and(|p| p.enabled) {
                    return Err("该设备已停用".into());
                }
                if !self.connections.contains_key(&peer) {
                    return Err("该设备当前不在线".into());
                }
                let snapshot = self
                    .clipboard
                    .read_now()
                    .await
                    .map_err(|e| format!("无法读取剪贴板：{e}"))?;
                if snapshot.sensitive {
                    return Err("敏感或临时剪贴板内容不会共享".into());
                }
                let Some(data) = snapshot.data.clone() else {
                    return Err("此剪贴板内容不支持共享".into());
                };
                match &data {
                    ClipboardData::Text(text) if text.is_empty() => {
                        return Err("剪贴板文本为空".into())
                    }
                    ClipboardData::Text(text) if text.len() > MAX_TEXT_BYTES => {
                        return Err("文本超过 256 KiB 上限".into())
                    }
                    ClipboardData::Files(paths) if paths.is_empty() => {
                        return Err("剪贴板没有文件".into())
                    }
                    _ => {}
                }
                let version = self.bump_local_intent();
                self.cancel_outgoing_all(true, CancelReason::Superseded);
                self.drop_incoming(Some(CancelReason::Superseded), None);
                self.dispatch_snapshot(snapshot, version, Some(peer), true)
            }
            UiCommand::SendFiles { peer, paths } => {
                let peer = peer
                    .parse::<DeviceId>()
                    .map_err(|_| "设备标识无效".to_string())?;
                if !self.peers.get(&peer).is_some_and(|p| p.enabled) {
                    return Err("该设备已停用".into());
                }
                if !self.connections.contains_key(&peer) {
                    return Err("该设备当前不在线".into());
                }
                if paths.is_empty() {
                    return Err("没有要发送的文件".into());
                }
                let snapshot = ClipboardSnapshot {
                    sequence: 0,
                    sensitive: false,
                    data: Some(ClipboardData::Files(paths)),
                };
                let version = self.bump_local_intent();
                self.cancel_outgoing_all(true, CancelReason::Superseded);
                self.drop_incoming(Some(CancelReason::Superseded), None);
                self.dispatch_snapshot(snapshot, version, Some(peer), true)
            }
            UiCommand::CancelTransfer { id } => self.cancel_transfer_by_id(&id),
            UiCommand::SetAutostart { enabled } => {
                #[cfg(desktop)]
                {
                    let result = if enabled {
                        self.app.autolaunch().enable()
                    } else {
                        self.app.autolaunch().disable()
                    };
                    result.map_err(|e| format!("无法设置开机启动：{e}"))?;
                    self.autostart = enabled;
                    self.dirty = true;
                    Ok(())
                }
                #[cfg(mobile)]
                {
                    let _ = enabled;
                    Err("Android 版不支持登录时自动启动".into())
                }
            }
            UiCommand::SetQuota { bytes } => {
                if bytes < 256 * 1024 * 1024 {
                    return Err("收件箱配额至少为 256 MiB".into());
                }
                if bytes > 10 * 1024 * 1024 * 1024 * 1024 {
                    return Err("收件箱配额过大".into());
                }
                self.config.inbox_quota_bytes = bytes;
                let _ = self.persist_config();
                self.dirty = true;
                Ok(())
            }
            UiCommand::SetInboxDir { dir } => {
                if self.incoming.is_some() {
                    return Err("有文件正在接收，暂时不能更换收件箱".into());
                }
                let path = PathBuf::from(dir.trim());
                if !path.is_absolute() {
                    return Err("收件箱路径必须是绝对路径".into());
                }
                if path == self.config.inbox_path() {
                    return Ok(());
                }
                config::prepare_custom_inbox(&path)?;
                self.config.inbox_dir = path.to_string_lossy().into_owned();
                self.inbox_used_bytes = config::inbox_bytes(&path);
                self.inbox_index = config::load_inbox_index(&path);
                self.last_inbox_scan = Instant::now();
                self.last_cleanup_at = Instant::now()
                    .checked_sub(Duration::from_secs(60))
                    .unwrap_or_else(Instant::now);
                let _ = self.persist_config();
                self.set_activity("已更改收件箱位置", None, true);
                Ok(())
            }
            UiCommand::SetRetention { days } => {
                if days > 365 {
                    return Err("自动清理天数必须在 0 到 365 之间（0 表示按配额清理）".into());
                }
                self.config.retention_days = days;
                let _ = self.persist_config();
                self.last_cleanup_at = Instant::now()
                    .checked_sub(Duration::from_secs(60))
                    .unwrap_or_else(Instant::now);
                self.set_activity(
                    if days == 0 {
                        "已关闭按天自动清理，仍会按配额清理".to_string()
                    } else {
                        format!("接收的文件保留 {days} 天后自动清理")
                    },
                    None,
                    true,
                );
                self.dirty = true;
                Ok(())
            }
            UiCommand::RecheckNetwork => {
                network::request_local_network_permission();
                if !self.network_check_inflight {
                    self.network_report = None;
                    self.network_check_inflight = false;
                    self.last_network_check_at = Instant::now()
                        .checked_sub(Duration::from_secs(30))
                        .unwrap_or_else(Instant::now);
                    self.dirty = true;
                }
                Ok(())
            }
            UiCommand::OpenNetworkSettings => network::open_network_settings(),
            UiCommand::SetLanguage { language } => {
                let normalized = config::normalize_language(&language).to_string();
                if self.config.language != normalized {
                    self.config.language = normalized;
                    self.persist_config()?;
                    self.dirty = true;
                }
                Ok(())
            }
            UiCommand::UseClipboardEntry { id } => self.use_clipboard_history_entry(id).await,
            UiCommand::ClearClipboardHistory => {
                self.clipboard_history.clear();
                self.dirty = true;
                Ok(())
            }
            UiCommand::OpenInbox => {
                config::ensure_inbox(&self.config.inbox_path())?;
                #[cfg(desktop)]
                {
                    open::that(self.config.inbox_path())
                        .map_err(|e| format!("无法打开收件箱：{e}"))?;
                    Ok(())
                }
                #[cfg(mobile)]
                {
                    Err("Android 版暂不支持直接打开收件箱".into())
                }
            }
        }
    }
}
impl Runtime {
    async fn handle_message(&mut self, peer: DeviceId, conn_id: u64, message: WireMessage) {
        if self
            .connections
            .get(&peer)
            .is_none_or(|c| c.conn_id != conn_id)
        {
            return;
        }
        let Some(record) = self.peers.get(&peer) else {
            return;
        };
        if !record.enabled {
            return;
        }
        match message {
            WireMessage::Hello { .. } => {}
            WireMessage::Text {
                event_id,
                version,
                text,
            } => self.handle_remote_text(peer, event_id, version, text).await,
            WireMessage::FileOffer {
                event_id,
                version,
                manifest,
            } => {
                self.handle_file_offer(peer, event_id, version, manifest)
                    .await
            }
            WireMessage::FileAccept { event_id } => self.handle_file_accept(peer, event_id),
            WireMessage::FileChunk {
                event_id,
                index,
                offset,
                data,
            } => self.handle_file_chunk(peer, event_id, index, offset, data),
            WireMessage::FileEnd {
                event_id,
                index,
                sha256,
            } => self.handle_file_end(peer, event_id, index, sha256),
            WireMessage::FileComplete { event_id } => self.handle_file_complete(peer, event_id),
            WireMessage::FileProgress {
                event_id,
                bytes,
                files_done,
            } => self.handle_outgoing_progress(peer, event_id, bytes, files_done),
            WireMessage::Ack {
                event_id,
                status,
                detail,
            } => self.handle_ack(peer, event_id, status, detail),
            WireMessage::Cancel { event_id, reason } => {
                self.handle_remote_cancel(peer, event_id, reason)
            }
            WireMessage::Unpair => {
                self.remove_peer_trust(peer, false, false);
                self.set_activity("对方已解除配对", None, true);
            }
            WireMessage::Ping => self.send_wire(peer, WireMessage::Pong),
            WireMessage::Pong => {}
        }
    }

    async fn handle_remote_text(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        version: Version,
        text: String,
    ) {
        if self.paused {
            self.send_ack(peer, event_id, AckStatus::Paused, None);
            return;
        }
        if !self.peers.get(&peer).is_some_and(|p| p.enabled) {
            self.send_ack(peer, event_id, AckStatus::Rejected, None);
            return;
        }
        if let Some(candidate) = self.newest_candidate() {
            if version <= candidate {
                let status = if self.current_version == Some(version) {
                    AckStatus::AlreadyCurrent
                } else {
                    AckStatus::Superseded
                };
                self.send_ack(peer, event_id, status, None);
                return;
            }
        }
        if text.len() > MAX_TEXT_BYTES {
            self.send_ack(
                peer,
                event_id,
                AckStatus::Rejected,
                Some("文本超过上限".into()),
            );
            return;
        }
        self.drop_incoming(Some(CancelReason::Superseded), None);
        let name = self.peer_name(peer);
        match self.clipboard.write_text(text.clone()).await {
            Ok(_) => {
                self.cancel_outgoing_all(true, CancelReason::Superseded);
                self.current_version = Some(version);
                self.counter = self.counter.max(version.counter);
                self.clipboard_content = Some(ClipboardData::Text(text.clone()));
                self.remember_clipboard(ClipboardData::Text(text), name.clone(), Some(version));
                self.send_ack(peer, event_id, AckStatus::Applied, None);
                self.set_activity(format!("已接收来自 {name} 的文本"), None, true);
            }
            Err(error) => {
                self.send_ack(
                    peer,
                    event_id,
                    AckStatus::Failed,
                    Some("无法写入本机剪贴板".into()),
                );
                self.set_activity("同步文本失败", Some(error), false);
            }
        }
    }

    async fn handle_file_offer(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        version: Version,
        manifest: FileManifest,
    ) {
        if self.paused {
            self.send_ack(peer, event_id, AckStatus::Paused, None);
            return;
        }
        if !self.peers.get(&peer).is_some_and(|p| p.enabled) {
            self.send_ack(peer, event_id, AckStatus::Rejected, None);
            return;
        }
        if let Some(candidate) = self.newest_candidate() {
            if version <= candidate {
                let status = if self.current_version == Some(version) {
                    AckStatus::AlreadyCurrent
                } else {
                    AckStatus::Superseded
                };
                self.send_ack(peer, event_id, status, None);
                return;
            }
        }
        if let Err(error) = files::validate_manifest(&manifest) {
            self.send_ack(peer, event_id, AckStatus::Rejected, Some(error.to_string()));
            return;
        }
        let prepared = match files::prepare_manifest(&manifest, cfg!(windows)) {
            Ok(value) => value,
            Err(error) => {
                self.send_ack(peer, event_id, AckStatus::Rejected, Some(error.to_string()));
                return;
            }
        };
        let total = prepared.total_bytes;
        // A newer offer supersedes the older in-flight receive before we try to make room.
        self.drop_incoming(Some(CancelReason::Superseded), None);
        if !self.cleanup_inbox(total, true).await {
            self.send_ack(
                peer,
                event_id,
                AckStatus::Failed,
                Some("收件箱配额不足".into()),
            );
            self.set_activity(
                "接收文件失败",
                Some("收件箱配额不足；当前剪贴板引用的文件受保护，请先复制其他内容、清理收件箱或调高配额".into()),
                false,
            );
            return;
        }
        let inbox = self.config.inbox_path();
        if let Ok(available) = fs2::available_space(&inbox) {
            if available < total.saturating_add(64 * 1024 * 1024) {
                self.send_ack(
                    peer,
                    event_id,
                    AckStatus::Failed,
                    Some("磁盘可用空间不足".into()),
                );
                self.set_activity("接收文件失败", Some("磁盘可用空间不足".into()), false);
                return;
            }
        }
        let final_dir = unique_batch_dir(&inbox, event_id);
        let temp_root =
            inbox
                .join(".incoming")
                .join(format!("{}-{}", now_ms(), hex::encode(&event_id[..4])));
        let (commands, command_rx) = mpsc::channel(128);
        let cancel = CancellationToken::new();
        let transfer_id = transfer_id("in", event_id, peer);
        let file_count = prepared.file_count;
        let rename_count = prepared.renamed;
        transfer_io::spawn_incoming_writer(
            event_id,
            peer,
            prepared.clone(),
            temp_root.clone(),
            final_dir.clone(),
            command_rx,
            cancel.clone(),
            self.events.clone(),
        );
        self.incoming = Some(Incoming {
            event_id,
            version,
            peer,
            transfer_id,
            prepared,
            temp_root,
            commands,
            cancel,
            phase: TransferPhase::Transferring,
            bytes_done: 0,
            files_done: 0,
            next_entry: 0,
            current: None,
        });
        self.send_wire(peer, WireMessage::FileAccept { event_id });
        self.set_activity(
            format!(
                "正在接收来自 {} 的 {} 个文件",
                self.peer_name(peer),
                file_count
            ),
            if rename_count > 0 {
                Some(format!("{rename_count} 个项目因文件名兼容性将改名"))
            } else {
                None
            },
            true,
        );
        self.dirty = true;
    }

    fn handle_file_accept(&mut self, peer: DeviceId, event_id: EventId) {
        let (manifest, sources, writer, cancel, signal) = {
            let Some(outgoing) = self.outgoing.as_mut() else {
                return;
            };
            if outgoing.event_id != event_id {
                return;
            }
            let Some(state) = outgoing.peers.get_mut(&peer) else {
                return;
            };
            if state.accepted {
                return;
            }
            let (signal, receiver) = watch::channel(0u64);
            state.accepted = true;
            state.task_started = true;
            state.phase = TransferPhase::Transferring;
            state.acknowledged = Some(signal);
            let Some(conn) = self.connections.get(&peer) else {
                self.cancel_outgoing_for_peer(peer, false, CancelReason::Disconnected);
                return;
            };
            (
                outgoing.manifest.clone(),
                outgoing.sources.clone(),
                conn.writer.clone(),
                state.cancel.clone(),
                receiver,
            )
        };
        let _ = writer; // stream_outgoing receives the channel via the current connection below.
        let writer = match self.connections.get(&peer) {
            Some(conn) => conn.writer.clone(),
            None => {
                self.cancel_outgoing_for_peer(peer, false, CancelReason::Disconnected);
                return;
            }
        };
        transfer_io::stream_outgoing(
            event_id,
            peer,
            manifest,
            (*sources).clone(),
            writer,
            cancel,
            signal,
            self.events.clone(),
        );
        self.dirty = true;
    }

    fn fail_incoming(&mut self, peer: DeviceId, event_id: EventId, error: &str) {
        if !self
            .incoming
            .as_ref()
            .is_some_and(|i| i.peer == peer && i.event_id == event_id)
        {
            return;
        }
        self.drop_incoming(None, Some((AckStatus::Failed, Some(error.to_string()))));
        self.set_activity("接收文件失败", Some(error.to_string()), false);
    }

    fn handle_file_chunk(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        index: u32,
        offset: u64,
        data: Vec<u8>,
    ) {
        if !self
            .incoming
            .as_ref()
            .is_some_and(|i| i.peer == peer && i.event_id == event_id)
        {
            return;
        }
        let mut failure: Option<String> = None;
        {
            let inc = self.incoming.as_mut().unwrap();
            let Some(entry) = inc.prepared.entries.get(index as usize) else {
                self.fail_incoming(peer, event_id, "文件块指向未知文件");
                return;
            };
            let FileKind::File { .. } = entry.kind else {
                self.fail_incoming(peer, event_id, "目录不能接收文件块");
                return;
            };
            if inc.current.is_none() {
                let mut found = None;
                for (position, candidate) in
                    inc.prepared.entries.iter().enumerate().skip(inc.next_entry)
                {
                    if let FileKind::File { size } = candidate.kind {
                        found = Some((position, size));
                        break;
                    }
                }
                match found {
                    Some((position, expected_size)) if position == index as usize => {
                        inc.current = Some(IncomingCurrent {
                            index,
                            expected_size,
                            offset: 0,
                        });
                    }
                    _ => {
                        self.fail_incoming(peer, event_id, "文件块顺序无效");
                        return;
                    }
                }
            }
            let current = inc.current.as_mut().unwrap();
            if current.index != index || current.offset != offset {
                self.fail_incoming(peer, event_id, "文件块顺序或偏移无效");
                return;
            }
            if current.offset.saturating_add(data.len() as u64) > current.expected_size {
                self.fail_incoming(peer, event_id, "文件块超出声明大小");
                return;
            }
            current.offset += data.len() as u64;
            match inc.commands.try_send(InboundCommand::Chunk {
                index,
                offset,
                data,
            }) {
                Ok(()) => {}
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    failure = Some("接收端来不及写入，传输已取消".into())
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                    failure = Some("接收任务已停止".into())
                }
            }
        }
        if let Some(message) = failure {
            self.fail_incoming(peer, event_id, &message);
        }
    }

    fn handle_file_end(&mut self, peer: DeviceId, event_id: EventId, index: u32, sha256: [u8; 32]) {
        if !self
            .incoming
            .as_ref()
            .is_some_and(|i| i.peer == peer && i.event_id == event_id)
        {
            return;
        }
        let mut failure: Option<String> = None;
        {
            let inc = self.incoming.as_mut().unwrap();
            let Some(entry) = inc.prepared.entries.get(index as usize) else {
                self.fail_incoming(peer, event_id, "文件结束指向未知文件");
                return;
            };
            let FileKind::File { size } = entry.kind else {
                self.fail_incoming(peer, event_id, "目录不能结束文件");
                return;
            };
            if let Some(current) = &inc.current {
                if current.index != index || current.offset != current.expected_size {
                    self.fail_incoming(peer, event_id, "文件结束偏移无效");
                    return;
                }
            } else {
                let mut found = None;
                for (position, candidate) in
                    inc.prepared.entries.iter().enumerate().skip(inc.next_entry)
                {
                    if let FileKind::File { size } = candidate.kind {
                        found = Some((position, size));
                        break;
                    }
                }
                let empty_hash: [u8; 32] = Sha256::digest([]).into();
                if found != Some((index as usize, size)) || size != 0 || sha256 != empty_hash {
                    self.fail_incoming(peer, event_id, "空文件结束信息无效");
                    return;
                }
            }
            inc.current = None;
            inc.next_entry = index as usize + 1;
            match inc.commands.try_send(InboundCommand::End { index, sha256 }) {
                Ok(()) => {}
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    failure = Some("接收端来不及写入，传输已取消".into())
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                    failure = Some("接收任务已停止".into())
                }
            }
        }
        if let Some(message) = failure {
            self.fail_incoming(peer, event_id, &message);
        }
    }

    fn handle_file_complete(&mut self, peer: DeviceId, event_id: EventId) {
        let mut failure: Option<String> = None;
        {
            let Some(inc) = self.incoming.as_mut() else {
                return;
            };
            if inc.peer != peer || inc.event_id != event_id {
                return;
            }
            if inc.current.is_some() {
                failure = Some("仍有文件未结束".into());
            } else if inc
                .prepared
                .entries
                .iter()
                .enumerate()
                .skip(inc.next_entry)
                .any(|(_, e)| matches!(e.kind, FileKind::File { .. }))
            {
                failure = Some("仍有文件未发送".into());
            } else {
                match inc.commands.try_send(InboundCommand::Complete) {
                    Ok(()) => {
                        inc.phase = TransferPhase::Finalizing;
                        inc.files_done = inc.prepared.file_count;
                        inc.bytes_done = inc.bytes_done.min(inc.prepared.total_bytes);
                    }
                    Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                        failure = Some("接收端来不及写入，传输已取消".into())
                    }
                    Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                        failure = Some("接收任务已停止".into())
                    }
                }
            }
        }
        if let Some(message) = failure {
            self.fail_incoming(peer, event_id, &message);
        } else {
            self.dirty = true;
        }
    }

    fn handle_incoming_progress(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        bytes: u64,
        files_done: u32,
    ) {
        let Some(inc) = self.incoming.as_mut() else {
            return;
        };
        if inc.peer != peer || inc.event_id != event_id {
            return;
        }
        inc.bytes_done = bytes.min(inc.prepared.total_bytes);
        inc.files_done = files_done.min(inc.prepared.file_count);
        let progress = (inc.bytes_done, inc.files_done);
        self.dirty = true;
        self.send_wire(
            peer,
            WireMessage::FileProgress {
                event_id,
                bytes: progress.0,
                files_done: progress.1,
            },
        );
    }

    fn handle_outgoing_progress(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        bytes: u64,
        files_done: u32,
    ) {
        let Some(outgoing) = self.outgoing.as_mut() else {
            return;
        };
        if outgoing.event_id != event_id {
            return;
        }
        let total = outgoing.manifest.total_bytes();
        let count = outgoing.manifest.file_count();
        let Some(state) = outgoing.peers.get_mut(&peer) else {
            return;
        };
        state.bytes_done = bytes.min(total);
        state.files_done = files_done.min(count);
        if state.bytes_done >= total {
            state.phase = TransferPhase::Finalizing;
        }
        if let Some(signal) = &state.acknowledged {
            let _ = signal.send(state.bytes_done);
        }
        self.dirty = true;
    }

    fn handle_ack(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        status: AckStatus,
        detail: Option<String>,
    ) {
        if let Some(version) = self.pending_text.remove(&(peer, event_id)) {
            // A newer local copy or remote content has already made this request stale.
            // Its late acknowledgement must not overwrite the current activity.
            if self.newest_candidate() != Some(version) {
                return;
            }
            let name = self.peer_name(peer);
            if status.is_success() {
                self.set_activity(format!("文本已同步到 {name}"), None, true);
            } else {
                self.set_activity(status.label().to_string(), detail, false);
            }
            return;
        }
        let empty = {
            let Some(outgoing) = self.outgoing.as_mut() else {
                return;
            };
            if outgoing.event_id != event_id {
                return;
            }
            let Some(state) = outgoing.peers.remove(&peer) else {
                return;
            };
            state.cancel.cancel();
            outgoing.peers.is_empty()
        };
        let name = self.peer_name(peer);
        if status.is_success() {
            self.set_activity(format!("文件已发送到 {name}"), None, true);
        } else {
            self.set_activity(
                format!("文件发送到 {name} 未完成"),
                Some(detail.unwrap_or_else(|| status.label().to_string())),
                false,
            );
        }
        if empty {
            self.outgoing = None;
        }
        self.dirty = true;
    }

    fn handle_remote_cancel(&mut self, peer: DeviceId, event_id: EventId, reason: CancelReason) {
        let superseded = reason == CancelReason::Superseded;
        if self
            .incoming
            .as_ref()
            .is_some_and(|i| i.peer == peer && i.event_id == event_id)
        {
            self.drop_incoming(
                None,
                Some((
                    if superseded {
                        AckStatus::Superseded
                    } else {
                        AckStatus::Cancelled
                    },
                    if superseded {
                        Some("发送方复制了更新的内容，未完成的文件已丢弃。".into())
                    } else {
                        None
                    },
                )),
            );
            self.set_activity(
                if superseded {
                    "文件传输已被更新的内容取代"
                } else {
                    "文件传输已取消"
                },
                None,
                false,
            );
            return;
        }
        if self
            .outgoing
            .as_ref()
            .is_some_and(|o| o.event_id == event_id && o.peers.contains_key(&peer))
        {
            self.cancel_outgoing_for_peer(peer, false, reason);
            if superseded {
                self.set_activity(
                    "文件发送未完成",
                    Some("对方的剪贴板已有更新的内容，未完成的文件已丢弃。".into()),
                    false,
                );
            } else {
                self.set_activity("对方取消了文件传输", None, false);
            }
        }
    }

    fn handle_outgoing_task_finished(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        result: Result<(), String>,
    ) {
        let Some(outgoing) = self.outgoing.as_ref() else {
            return;
        };
        if outgoing.event_id != event_id || !outgoing.peers.contains_key(&peer) {
            return;
        }
        match result {
            Ok(()) => {
                if let Some(state) = self.outgoing.as_mut().and_then(|o| o.peers.get_mut(&peer)) {
                    state.phase = TransferPhase::Finalizing;
                }
                self.dirty = true;
            }
            Err(message) => {
                self.cancel_outgoing_for_peer(peer, true, CancelReason::Failed);
                self.set_activity("发送文件失败", Some(message), false);
            }
        }
    }

    fn handle_incoming_failed(&mut self, peer: DeviceId, event_id: EventId, error: String) {
        self.fail_incoming(peer, event_id, &error);
    }

    async fn handle_incoming_ready(
        &mut self,
        peer: DeviceId,
        event_id: EventId,
        final_dir: PathBuf,
        clipboard_paths: Vec<PathBuf>,
    ) {
        if !self
            .incoming
            .as_ref()
            .is_some_and(|i| i.peer == peer && i.event_id == event_id)
        {
            spawn_cleanup(final_dir);
            return;
        }
        let allowed = match &self.incoming {
            Some(inc) => {
                !self.paused
                    && self.peers.get(&peer).is_some_and(|p| p.enabled)
                    && self.current_version.is_none_or(|v| inc.version > v)
            }
            None => false,
        };
        if !allowed {
            self.drop_incoming(
                Some(CancelReason::Superseded),
                Some((AckStatus::Superseded, None)),
            );
            spawn_cleanup(final_dir);
            return;
        }
        let name = self.peer_name(peer);
        let history_paths: Vec<String> = clipboard_paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        match self.clipboard.write_files(clipboard_paths).await {
            Ok(_) => {
                let Some(inc) = self.incoming.take() else {
                    spawn_cleanup(final_dir);
                    return;
                };
                self.cancel_outgoing_all(true, CancelReason::Superseded);
                self.current_version = Some(inc.version);
                self.counter = self.counter.max(inc.version.counter);
                self.clipboard_content = Some(ClipboardData::Files(history_paths.clone()));
                self.remember_clipboard(
                    ClipboardData::Files(history_paths),
                    name.clone(),
                    Some(inc.version),
                );
                self.inbox_used_bytes = self
                    .inbox_used_bytes
                    .saturating_add(inc.prepared.total_bytes);
                self.last_inbox_scan = Instant::now();
                self.record_received_batch(
                    &final_dir,
                    inc.prepared.total_bytes,
                    inc.prepared.file_count,
                );
                self.send_ack(peer, event_id, AckStatus::Applied, None);
                self.set_activity(
                    format!(
                        "已接收来自 {name} 的 {} 个文件（{}）",
                        inc.prepared.file_count,
                        format_bytes(inc.prepared.total_bytes)
                    ),
                    None,
                    true,
                );
                // The new batch is now the clipboard's protected batch, so pressure/TTL cleanup
                // can safely remove older batches without breaking the just-set clipboard.
                self.last_cleanup_at = Instant::now();
                self.cleanup_inbox(0, false).await;
            }
            Err(error) => {
                self.drop_incoming(
                    None,
                    Some((AckStatus::Failed, Some("无法更新本机文件剪贴板".into()))),
                );
                spawn_cleanup(final_dir);
                self.set_activity("接收文件失败", Some(error), false);
            }
        }
        self.dirty = true;
    }

    fn protect_path(&self, path: &std::path::Path, protected: &mut HashSet<String>) {
        let inbox = self.config.inbox_path();
        let Ok(relative) = path.strip_prefix(&inbox) else {
            return;
        };
        let Some(std::path::Component::Normal(first)) = relative.components().next() else {
            return;
        };
        let name = first.to_string_lossy().into_owned();
        if self
            .inbox_index
            .batches
            .iter()
            .any(|batch| batch.name == name)
        {
            protected.insert(name);
        }
    }

    /// Applies age retention and quota pressure using only batches recorded in the inbox index.
    /// The clipboard's current file batch and files used by an active outgoing transfer are never deleted.
    /// Returns whether a pending incoming event fits after the planned eviction.
    async fn cleanup_inbox(&mut self, pending_bytes: u64, require_fit: bool) -> bool {
        let inbox = self.config.inbox_path();
        let actual = config::inbox_bytes(&inbox);
        self.inbox_used_bytes = actual;
        let indexed: u64 = self
            .inbox_index
            .batches
            .iter()
            .map(|batch| batch.bytes)
            .sum();
        let overhead = actual.saturating_sub(indexed);
        let mut protected = HashSet::new();
        match self.clipboard.read_now().await {
            Ok(snapshot) => {
                if let Some(ClipboardData::Files(paths)) = snapshot.data {
                    for path in paths {
                        self.protect_path(std::path::Path::new(&path), &mut protected);
                    }
                }
            }
            Err(_) => {
                for batch in &self.inbox_index.batches {
                    protected.insert(batch.name.clone());
                }
            }
        }
        if let Some(outgoing) = &self.outgoing {
            for source in outgoing.sources.iter() {
                self.protect_path(&source.source, &mut protected);
            }
        }
        let plan = plan_cleanup(
            &self.inbox_index.batches,
            &protected,
            now_ms(),
            self.config.inbox_quota_bytes,
            pending_bytes.saturating_add(overhead),
            self.config.retention_days,
        );
        if require_fit && !plan.fits {
            return false;
        }
        self.apply_cleanup_plan(inbox, plan).await;
        true
    }

    async fn apply_cleanup_plan(&mut self, inbox: PathBuf, plan: CleanupPlan) {
        if plan.remove.is_empty() {
            return;
        }
        let mut removed_names = HashSet::new();
        for batch in &plan.remove {
            let path = inbox.join(&batch.name);
            match tokio::fs::remove_dir_all(&path).await {
                Ok(()) => {
                    removed_names.insert(batch.name.clone());
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    removed_names.insert(batch.name.clone());
                }
                Err(_) => {}
            }
        }
        if removed_names.is_empty() {
            return;
        }
        self.inbox_index
            .batches
            .retain(|batch| !removed_names.contains(&batch.name));
        let _ = config::save_inbox_index(&inbox, &self.inbox_index);
        self.inbox_used_bytes = config::inbox_bytes(&inbox);
        self.last_inbox_scan = Instant::now();
        self.dirty = true;
    }

    fn record_received_batch(&mut self, final_dir: &std::path::Path, bytes: u64, file_count: u32) {
        let Some(name) = final_dir
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            return;
        };
        self.inbox_index.batches.retain(|batch| batch.name != name);
        self.inbox_index.batches.push(BatchRecord {
            name,
            created_at_ms: now_ms(),
            bytes,
            file_count,
        });
        let inbox = self.config.inbox_path();
        let _ = config::save_inbox_index(&inbox, &self.inbox_index);
    }

    fn respond_pairing(&mut self, accept: bool) -> Result<(), String> {
        let Some(PairingUi::Approval { decision, .. }) = self.pairing.take() else {
            return Err("当前没有等待确认的配对请求".into());
        };
        let Some(decision) = decision else {
            return Err("配对请求已处理".into());
        };
        if accept {
            decision
                .send(true)
                .map_err(|_| "配对请求已失效".to_string())?;
            self.pairing = Some(PairingUi::Waiting {
                message: "正在完成配对…".into(),
                expires: Instant::now() + Duration::from_secs(140),
            });
        } else {
            let _ = decision.send(false);
            self.pairing_attempt = self.pairing_attempt.wrapping_add(1);
            self.set_activity("已拒绝配对请求", None, true);
        }
        self.dirty = true;
        Ok(())
    }

    fn cancel_transfer_by_id(&mut self, id_value: &str) -> Result<(), String> {
        if let Some(outgoing) = self.outgoing.as_ref() {
            if let Some(peer) = outgoing
                .peers
                .iter()
                .find(|(_, p)| p.transfer_id == id_value)
                .map(|(peer, _)| *peer)
            {
                self.cancel_outgoing_for_peer(peer, true, CancelReason::User);
                self.set_activity(
                    format!("已取消发送到 {} 的文件传输", self.peer_name(peer)),
                    None,
                    true,
                );
                return Ok(());
            }
        }
        if self
            .incoming
            .as_ref()
            .is_some_and(|i| i.transfer_id == id_value)
        {
            self.drop_incoming(Some(CancelReason::User), Some((AckStatus::Cancelled, None)));
            self.set_activity("已取消接收文件", None, true);
            return Ok(());
        }
        Err("该传输已经结束".into())
    }
}
struct SpawnedConnection {
    writer: mpsc::UnboundedSender<WireMessage>,
    cancel: CancellationToken,
    name: String,
}

fn spawn_connection_tasks(
    events: mpsc::UnboundedSender<RuntimeEvent>,
    peer: DeviceId,
    session: EstablishedSession,
    conn_id: u64,
) -> SpawnedConnection {
    let EstablishedSession {
        mut reader,
        mut writer,
        transport,
        peer_name,
        peer_address: _,
    } = session;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WireMessage>();
    let cancel = CancellationToken::new();
    let writer_cancel = cancel.clone();
    let writer_events = events.clone();
    let writer_transport = transport.clone();
    tokio::spawn(async move {
        let mut fragmenter = Fragmenter::default();
        loop {
            let message = tokio::select! {
                _ = writer_cancel.cancelled() => break,
                message = out_rx.recv() => match message { Some(message) => message, None => break },
            };
            let frames = {
                let mut state = writer_transport
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                session::encrypt_wire(&mut state, &mut fragmenter, &message)
            };
            let Ok(frames) = frames else {
                break;
            };
            let mut failed = false;
            for frame in frames {
                if read_or_write_frame(&mut writer, &frame).await.is_err() {
                    failed = true;
                    break;
                }
            }
            if failed {
                break;
            }
        }
        writer_cancel.cancel();
        let _ = writer_events.send(RuntimeEvent::Disconnected { peer, conn_id });
    });
    let reader_cancel = cancel.clone();
    let reader_events = events.clone();
    tokio::spawn(async move {
        let mut reassembler = Reassembler::default();
        loop {
            let incoming = tokio::select! {
                _ = reader_cancel.cancelled() => break,
                frame = read_frame(&mut reader, MAX_NOISE_FRAME) => match frame { Ok(frame) => frame, Err(_) => break },
            };
            let message = {
                let mut state = transport
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                session::decrypt_wire(&mut state, &mut reassembler, &incoming)
            };
            match message {
                Ok(Some(message)) => {
                    if reader_events
                        .send(RuntimeEvent::Message {
                            peer,
                            conn_id,
                            message,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
        reader_cancel.cancel();
        let _ = reader_events.send(RuntimeEvent::Disconnected { peer, conn_id });
    });
    SpawnedConnection {
        writer: out_tx,
        cancel,
        name: peer_name,
    }
}

async fn read_or_write_frame(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    frame: &[u8],
) -> Result<(), ProtocolError> {
    write_frame(writer, frame, MAX_NOISE_FRAME).await
}

fn spawn_accept_loop(listener: TcpListener, events: mpsc::UnboundedSender<RuntimeEvent>) {
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((mut stream, address)) => {
                    let _ = stream.set_nodelay(true);
                    let events = events.clone();
                    tokio::spawn(async move {
                        let prelude =
                            timeout(Duration::from_secs(3), net::read_prelude(&mut stream)).await;
                        match prelude {
                            Ok(Ok(Prelude::Pair)) => {
                                let _ = events.send(RuntimeEvent::PairIncoming { stream, address });
                            }
                            Ok(Ok(Prelude::Session { initiator })) => {
                                let _ = events.send(RuntimeEvent::SessionIncoming {
                                    stream,
                                    address,
                                    claimed: initiator,
                                });
                            }
                            _ => {}
                        }
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(300)).await,
            }
        }
    });
}

fn spawn_discovery(
    device_name: String,
    port: u16,
    instance: String,
    events: mpsc::UnboundedSender<RuntimeEvent>,
) {
    std::thread::Builder::new()
        .name("lanclip-mdns".into())
        .spawn(
            move || match Discovery::start_with_instance(&device_name, port, &instance) {
                Ok(discovery) => loop {
                    match discovery.events.recv() {
                        Ok(DiscoveryEvent::Found(service)) => {
                            if events.send(RuntimeEvent::DiscoveryFound(service)).is_err() {
                                break;
                            }
                        }
                        Ok(DiscoveryEvent::Lost { fullname, source }) => {
                            if events
                                .send(RuntimeEvent::DiscoveryLost { fullname, source })
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                },
                Err(error) => {
                    let _ = events.send(RuntimeEvent::DiscoveryUnavailable(error));
                }
            },
        )
        .ok();
}

fn spawn_broadcast_discovery(
    device_name: String,
    port: u16,
    instance: String,
    events: mpsc::UnboundedSender<RuntimeEvent>,
) {
    std::thread::Builder::new()
        .name("lanclip-broadcast".into())
        .spawn(move || {
            match BroadcastDiscovery::start_with_instance(&device_name, port, &instance) {
                Ok(discovery) => loop {
                    match discovery.events.recv() {
                        Ok(DiscoveryEvent::Found(service)) => {
                            if events.send(RuntimeEvent::DiscoveryFound(service)).is_err() {
                                break;
                            }
                        }
                        Ok(DiscoveryEvent::Lost { fullname, source }) => {
                            if events
                                .send(RuntimeEvent::DiscoveryLost { fullname, source })
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                },
                Err(error) => {
                    let _ = events.send(RuntimeEvent::BroadcastUnavailable(error));
                }
            }
        })
        .ok();
}

fn spawn_cleanup(path: PathBuf) {
    tokio::spawn(async move {
        let _ = tokio::fs::remove_dir_all(path).await;
    });
}

/// Gives already queued control messages (unpair/cancel) time to leave the writer task.
fn delay_close(connection: ConnHandle) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        connection.cancel.cancel();
    });
}

fn unique_batch_dir(inbox: &std::path::Path, event_id: EventId) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let base = format!("{}_{}", stamp, hex::encode(&event_id[..4]));
    let mut candidate = inbox.join(&base);
    let mut counter = 2u32;
    while candidate.exists() {
        candidate = inbox.join(format!("{base}_{counter}"));
        counter += 1;
    }
    candidate
}

const PAIR_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn generate_pairing_code() -> String {
    use rand::seq::SliceRandom;
    let mut rng = rand::thread_rng();
    let selected: String = (0..8)
        .map(|_| *PAIR_ALPHABET.choose(&mut rng).expect("nonempty alphabet") as char)
        .collect();
    format!("{}-{}", &selected[..4], &selected[4..])
}

fn normalize_pairing_code(value: &str) -> Option<String> {
    let normalized: String = value
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if normalized.len() != 8 || !normalized.bytes().all(|b| PAIR_ALPHABET.contains(&b)) {
        return None;
    }
    Some(format!("{}-{}", &normalized[..4], &normalized[4..]))
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    if bytes < KIB {
        return format!("{bytes} B");
    }
    if bytes < KIB * KIB {
        return format!("{:.1} KiB", bytes as f64 / KIB as f64);
    }
    if bytes < KIB * KIB * KIB {
        return format!("{:.1} MiB", bytes as f64 / (KIB * KIB) as f64);
    }
    format!("{:.2} GiB", bytes as f64 / (KIB * KIB * KIB) as f64)
}

#[cfg(test)]
mod clipboard_history_tests {
    use super::*;

    #[test]
    fn clipboard_preview_is_compact_and_named() {
        let (kind, preview) = clipboard_preview(&ClipboardData::Text("  first\n\nsecond  ".into()));
        assert_eq!(kind, "text");
        assert_eq!(preview, "first second");
        let (kind, preview) = clipboard_preview(&ClipboardData::Files(vec![
            "/tmp/report.pdf".into(),
            "/tmp/notes.txt".into(),
        ]));
        assert_eq!(kind, "files");
        assert_eq!(preview, "report.pdf · notes.txt");
    }

    #[test]
    fn clipboard_history_availability_checks_files() {
        assert!(clipboard_data_available(&ClipboardData::Text("x".into())));
        assert!(!clipboard_data_available(&ClipboardData::Files(vec![
            "/this-lanclip-history-path-does-not-exist".into(),
        ])));
    }

    #[test]
    fn only_identical_non_sensitive_content_is_a_duplicate_copy() {
        let same = ClipboardData::Text("same".into());
        let snapshot = ClipboardSnapshot {
            sequence: 2,
            sensitive: false,
            data: Some(same.clone()),
        };
        assert!(is_duplicate_clipboard_copy(Some(&same), &snapshot));
        assert!(!is_duplicate_clipboard_copy(None, &snapshot));
        assert!(!is_duplicate_clipboard_copy(
            Some(&ClipboardData::Text("other".into())),
            &snapshot,
        ));
        let sensitive = ClipboardSnapshot {
            sequence: 3,
            sensitive: true,
            data: Some(same.clone()),
        };
        assert!(!is_duplicate_clipboard_copy(Some(&same), &sensitive));
    }
}
