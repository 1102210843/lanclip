use rand::{rngs::OsRng, RngCore};
use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::{fmt, str::FromStr};

/// Truncated SHA-256 of a device's X25519 public key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId(pub [u8; 16]);

impl DeviceId {
    pub fn derive(public_key: &[u8; 32]) -> Self {
        let digest = Sha256::digest(public_key);
        let mut id = [0u8; 16];
        id.copy_from_slice(&digest[..16]);
        Self(id)
    }
    pub fn to_hex(self) -> String {
        hex::encode(self.0)
    }
    pub fn short(self) -> String {
        hex::encode(&self.0[..4])
    }
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl FromStr for DeviceId {
    type Err = hex::FromHexError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let bytes = hex::decode(value)?;
        if bytes.len() != 16 {
            return Err(hex::FromHexError::InvalidStringLength);
        }
        let mut id = [0u8; 16];
        id.copy_from_slice(&bytes);
        Ok(Self(id))
    }
}

impl Serialize for DeviceId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}
impl<'de> Deserialize<'de> for DeviceId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = String::deserialize(d)?;
        value.parse().map_err(D::Error::custom)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerRecord {
    pub id: DeviceId,
    pub name: String,
    /// Lower-case hex encoding of the pinned X25519 public key.
    pub public_key: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub paired_at: u64,
}

fn default_true() -> bool {
    true
}

impl PeerRecord {
    pub fn public_key_bytes(&self) -> Result<[u8; 32], String> {
        let bytes =
            hex::decode(&self.public_key).map_err(|_| "invalid peer public key".to_string())?;
        bytes
            .try_into()
            .map_err(|_| "invalid peer public key length".to_string())
    }
}

pub type EventId = [u8; 16];
pub type Epoch = [u64; 2];

/// Total order used for last-writer-wins convergence.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub epoch: Epoch,
    pub counter: u64,
    pub device: DeviceId,
}

impl Version {
    pub fn initial(counter: u64, device: DeviceId) -> Self {
        Self {
            epoch: [0, 0],
            counter,
            device,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum FileKind {
    Directory,
    File { size: u64 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    /// Slash-separated path relative to the top-level copied items.
    pub path: String,
    pub kind: FileKind,
}

impl FileEntry {
    pub fn size(&self) -> u64 {
        match self.kind {
            FileKind::Directory => 0,
            FileKind::File { size } => size,
        }
    }
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, FileKind::Directory)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct FileManifest {
    pub entries: Vec<FileEntry>,
}

impl FileManifest {
    pub fn total_bytes(&self) -> u64 {
        self.entries.iter().map(FileEntry::size).sum()
    }
    pub fn file_count(&self) -> u32 {
        self.entries.iter().filter(|e| !e.is_dir()).count() as u32
    }
    pub fn directory_count(&self) -> u32 {
        self.entries.iter().filter(|e| e.is_dir()).count() as u32
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum AckStatus {
    Applied,
    AlreadyCurrent,
    Superseded,
    Paused,
    Rejected,
    Cancelled,
    Failed,
}

impl AckStatus {
    pub fn is_success(self) -> bool {
        matches!(self, Self::Applied | Self::AlreadyCurrent)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Applied => "已同步",
            Self::AlreadyCurrent => "已是最新",
            Self::Superseded => "对方的剪贴板已有更新的内容",
            Self::Paused => "对方已暂停或禁用此设备",
            Self::Rejected => "被对方拒绝",
            Self::Cancelled => "已取消",
            Self::Failed => "同步失败",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum CancelReason {
    Superseded,
    Paused,
    Disabled,
    Unpaired,
    User,
    Disconnected,
    Failed,
}

pub fn random_event_id() -> EventId {
    let mut id = [0u8; 16];
    OsRng.fill_bytes(&mut id);
    id
}

pub fn random_epoch() -> Epoch {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let mut epoch = [0u64; 2];
    epoch[0] = u64::from_le_bytes(bytes[..8].try_into().expect("eight bytes"));
    epoch[1] = u64::from_le_bytes(bytes[8..].try_into().expect("eight bytes"));
    epoch
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardData {
    Text(String),
    Files(Vec<String>),
}

/// Read from the OS clipboard. The sequence is the platform change counter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    pub sequence: u64,
    pub sensitive: bool,
    pub data: Option<ClipboardData>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairRequestInfo {
    pub name: String,
    pub fingerprint: String,
    pub address: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_round_trips_through_json() {
        let id = DeviceId([7; 16]);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(id, serde_json::from_str(&json).unwrap());
    }

    #[test]
    fn versions_order_by_epoch_then_counter_then_device() {
        let a = DeviceId([1; 16]);
        let b = DeviceId([2; 16]);
        let v1 = Version {
            epoch: [1, 0],
            counter: 9,
            device: b,
        };
        let v2 = Version {
            epoch: [2, 0],
            counter: 0,
            device: a,
        };
        let v3 = Version {
            epoch: [1, 0],
            counter: 9,
            device: a,
        };
        assert!(v1 > v3);
        assert!(v2 > v1);
    }
}
