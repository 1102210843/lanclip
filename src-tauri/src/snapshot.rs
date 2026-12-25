use lanclip_core::{
    model::PairRequestInfo,
    progress::{ProgressSummary, TransferView},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub name: String,
    pub id: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerView {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
    pub enabled: bool,
    pub online: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NearbyView {
    pub fullname: String,
    pub name: String,
    pub endpoints: Vec<String>,
    pub compatible: bool,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PairingStage {
    Offering,
    Waiting,
    Approval,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingView {
    pub stage: PairingStage,
    pub code: Option<String>,
    pub addresses: Vec<String>,
    pub expires_in_secs: u64,
    pub request: Option<PairRequestInfo>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkCheckItem {
    pub id: String,
    pub label: String,
    /// ok, info, warn or error
    pub status: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkCheckView {
    /// checking, ready or attention
    pub status: String,
    pub summary: String,
    pub items: Vec<NetworkCheckItem>,
    pub checked_at_ms: Option<u64>,
    pub can_open_settings: bool,
}

impl NetworkCheckView {
    pub fn checking() -> Self {
        Self {
            status: "checking".into(),
            summary: "正在检查局域网环境…".into(),
            items: Vec::new(),
            checked_at_ms: None,
            can_open_settings: true,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityView {
    pub summary: String,
    pub detail: Option<String>,
    pub success: bool,
    pub at_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardHistoryView {
    pub id: u64,
    /// "text" or "files".
    pub kind: String,
    /// Short one-line preview; the full content stays in the runtime.
    pub preview: String,
    /// Local computer or the peer name this copy came from.
    pub source: String,
    pub at_ms: u64,
    pub is_current: bool,
    pub available: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    pub device: DeviceView,
    pub paused: bool,
    pub autostart: bool,
    pub inbox_dir: String,
    pub inbox_used_bytes: u64,
    pub inbox_quota_bytes: u64,
    pub retention_days: u32,
    pub addresses: Vec<String>,
    pub port: u16,
    pub mdns_available: bool,
    pub peers: Vec<PeerView>,
    pub nearby: Vec<NearbyView>,
    pub transfers: Vec<TransferView>,
    pub progress: ProgressSummary,
    pub pairing: Option<PairingView>,
    pub activity: Option<ActivityView>,
    pub clipboard_history: Vec<ClipboardHistoryView>,
    pub language: String,
    /// "android" on the mobile client; "desktop" for macOS, Windows and Linux.
    pub platform: String,
    pub network_check: NetworkCheckView,
    pub fatal_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiCommand {
    GetState,
    BeginPairing,
    CancelPairing,
    SubmitPairing { address: String, code: String },
    RespondPairing { accept: bool },
    SetPaused { paused: bool },
    SetPeerEnabled { peer: String, enabled: bool },
    Unpair { peer: String },
    SendCurrent { peer: String },
    SendFiles { peer: String, paths: Vec<String> },
    CancelTransfer { id: String },
    SetAutostart { enabled: bool },
    SetQuota { bytes: u64 },
    SetInboxDir { dir: String },
    SetRetention { days: u32 },
    RecheckNetwork,
    OpenNetworkSettings,
    OpenInbox,
    UseClipboardEntry { id: u64 },
    ClearClipboardHistory,
    SetLanguage { language: String },
}
