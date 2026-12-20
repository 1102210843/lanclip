use serde::{de::DeserializeOwned, Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{
    model::{AckStatus, CancelReason, DeviceId, Epoch, EventId, FileManifest, Version},
    MAX_FILE_ENTRIES, MAX_TEXT_BYTES,
};

/// Largest serialized application message accepted from a peer.
pub const MAX_WIRE_MESSAGE: usize = 4 * 1024 * 1024;
/// Largest Noise ciphertext (Noise itself permits 65,535 bytes).
pub const MAX_NOISE_FRAME: usize = 65_535;
pub const MAX_FRAGMENT_COUNT: u32 = 256;
pub const FRAGMENT_DATA: usize = 16 * 1024;
pub const MAX_HELLO_NAME_BYTES: usize = 128;
pub const MAX_FILE_CHUNK: usize = 16 * 1024;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("message is too large")]
    TooLarge,
    #[error("invalid fragmented message")]
    InvalidFragments,
    #[error("unexpected fragmented message while another is incomplete")]
    InterleavedFragments,
    #[error("message encoding failed: {0}")]
    Encode(String),
    #[error("message version or shape is invalid")]
    InvalidMessage,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum WireMessage {
    Hello {
        protocol: u16,
        device_id: DeviceId,
        name: String,
        epoch: Epoch,
    },
    Text {
        event_id: EventId,
        version: Version,
        text: String,
    },
    FileOffer {
        event_id: EventId,
        version: Version,
        manifest: FileManifest,
    },
    FileAccept {
        event_id: EventId,
    },
    FileChunk {
        event_id: EventId,
        index: u32,
        offset: u64,
        data: Vec<u8>,
    },
    FileEnd {
        event_id: EventId,
        index: u32,
        sha256: [u8; 32],
    },
    FileComplete {
        event_id: EventId,
    },
    FileProgress {
        event_id: EventId,
        bytes: u64,
        files_done: u32,
    },
    Ack {
        event_id: EventId,
        status: AckStatus,
        detail: Option<String>,
    },
    Cancel {
        event_id: EventId,
        reason: CancelReason,
    },
    Ping,
    Pong,
    Unpair,
}

impl WireMessage {
    pub fn event_id(&self) -> Option<EventId> {
        match self {
            Self::Text { event_id, .. }
            | Self::FileOffer { event_id, .. }
            | Self::FileAccept { event_id }
            | Self::FileChunk { event_id, .. }
            | Self::FileEnd { event_id, .. }
            | Self::FileComplete { event_id }
            | Self::FileProgress { event_id, .. }
            | Self::Ack { event_id, .. }
            | Self::Cancel { event_id, .. } => Some(*event_id),
            _ => None,
        }
    }
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Hello { name, .. } if name.len() > MAX_HELLO_NAME_BYTES => {
                Err(ProtocolError::InvalidMessage)
            }
            Self::Text { text, .. } if text.len() > MAX_TEXT_BYTES => Err(ProtocolError::TooLarge),
            Self::FileOffer { manifest, .. } => {
                if manifest.entries.len() > MAX_FILE_ENTRIES {
                    return Err(ProtocolError::TooLarge);
                }
                if manifest.entries.iter().any(|e| e.path.is_empty()) {
                    return Err(ProtocolError::InvalidMessage);
                }
                Ok(())
            }
            Self::FileChunk { data, .. } if data.is_empty() || data.len() > MAX_FILE_CHUNK => {
                Err(ProtocolError::InvalidMessage)
            }
            Self::Ack { detail, .. } if detail.as_ref().is_some_and(|d| d.len() > 512) => {
                Err(ProtocolError::InvalidMessage)
            }
            _ => Ok(()),
        }
    }
}

pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtocolError> {
    postcard::to_allocvec(value).map_err(|e| ProtocolError::Encode(e.to_string()))
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ProtocolError> {
    postcard::from_bytes(bytes).map_err(|_| ProtocolError::InvalidMessage)
}

/// Splits one serialized message into Noise plaintext payloads.
pub struct Fragmenter {
    next_id: u64,
}

impl Default for Fragmenter {
    fn default() -> Self {
        Self { next_id: 1 }
    }
}

impl Fragmenter {
    pub fn fragment(&mut self, serialized: &[u8]) -> Result<Vec<Vec<u8>>, ProtocolError> {
        if serialized.len() > MAX_WIRE_MESSAGE {
            return Err(ProtocolError::TooLarge);
        }
        if serialized.len() <= FRAGMENT_DATA {
            let mut out = Vec::with_capacity(serialized.len() + 1);
            out.push(0);
            out.extend_from_slice(serialized);
            return Ok(vec![out]);
        }
        let parts = serialized.chunks(FRAGMENT_DATA).count();
        if parts > MAX_FRAGMENT_COUNT as usize {
            return Err(ProtocolError::TooLarge);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let mut out = Vec::with_capacity(parts);
        for (index, part) in serialized.chunks(FRAGMENT_DATA).enumerate() {
            let mut frame = Vec::with_capacity(part.len() + 17);
            frame.push(1);
            frame.extend_from_slice(&id.to_be_bytes());
            frame.extend_from_slice(&(index as u32).to_be_bytes());
            frame.extend_from_slice(&(parts as u32).to_be_bytes());
            frame.extend_from_slice(part);
            out.push(frame);
        }
        Ok(out)
    }
}

/// Reassembles fragmented Noise plaintexts. A sender never interleaves two messages.
#[derive(Default)]
pub struct Reassembler {
    current: Option<Assembly>,
}

struct Assembly {
    id: u64,
    total: u32,
    next: u32,
    bytes: Vec<u8>,
}

impl Reassembler {
    /// Returns the serialized message once all parts have arrived.
    pub fn push(&mut self, payload: &[u8]) -> Result<Option<Vec<u8>>, ProtocolError> {
        let Some(&kind) = payload.first() else {
            return Err(ProtocolError::InvalidFragments);
        };
        if kind == 0 {
            if self.current.is_some() {
                return Err(ProtocolError::InterleavedFragments);
            }
            if payload.len() - 1 > MAX_WIRE_MESSAGE {
                return Err(ProtocolError::TooLarge);
            }
            if payload.len() == 1 {
                return Err(ProtocolError::InvalidFragments);
            }
            return Ok(Some(payload[1..].to_vec()));
        }
        if kind != 1 || payload.len() < 17 {
            return Err(ProtocolError::InvalidFragments);
        }
        let id = u64::from_be_bytes(
            payload[1..9]
                .try_into()
                .map_err(|_| ProtocolError::InvalidFragments)?,
        );
        let index = u32::from_be_bytes(
            payload[9..13]
                .try_into()
                .map_err(|_| ProtocolError::InvalidFragments)?,
        );
        let total = u32::from_be_bytes(
            payload[13..17]
                .try_into()
                .map_err(|_| ProtocolError::InvalidFragments)?,
        );
        let data = &payload[17..];
        if total == 0
            || total > MAX_FRAGMENT_COUNT
            || index >= total
            || data.is_empty()
            || data.len() > FRAGMENT_DATA
        {
            return Err(ProtocolError::InvalidFragments);
        }
        if let Some(assembly) = &self.current {
            if assembly.id != id || assembly.total != total {
                return Err(ProtocolError::InterleavedFragments);
            }
        }
        if self.current.is_none() {
            if index != 0 {
                return Err(ProtocolError::InvalidFragments);
            }
            self.current = Some(Assembly {
                id,
                total,
                next: 0,
                bytes: Vec::new(),
            });
        }
        let assembly = self.current.as_mut().expect("assembly initialized");
        if index != assembly.next {
            return Err(ProtocolError::InvalidFragments);
        }
        if assembly.bytes.len() + data.len() > MAX_WIRE_MESSAGE {
            return Err(ProtocolError::TooLarge);
        }
        assembly.bytes.extend_from_slice(data);
        assembly.next += 1;
        if assembly.next == assembly.total {
            return Ok(Some(self.current.take().expect("complete assembly").bytes));
        }
        Ok(None)
    }
    pub fn is_incomplete(&self) -> bool {
        self.current.is_some()
    }
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    maximum: usize,
) -> Result<(), ProtocolError> {
    if bytes.is_empty() || bytes.len() > maximum || maximum > u32::MAX as usize {
        return Err(ProtocolError::TooLarge);
    }
    writer
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .await?;
    writer.write_all(bytes).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    maximum: usize,
) -> Result<Vec<u8>, ProtocolError> {
    let mut length = [0u8; 4];
    reader.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > maximum {
        return Err(ProtocolError::TooLarge);
    }
    let mut bytes = vec![0u8; length];
    reader.read_exact(&mut bytes).await?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmentation_round_trips_and_rejects_interleaving() {
        let mut fragmenter = Fragmenter::default();
        let original = vec![7u8; FRAGMENT_DATA * 2 + 13];
        let parts = fragmenter.fragment(&original).unwrap();
        assert_eq!(parts.len(), 3);
        let mut reassembler = Reassembler::default();
        assert!(reassembler.push(&parts[0]).unwrap().is_none());
        let mut wrong = parts[1].clone();
        wrong[9] = 3;
        assert!(matches!(
            reassembler.push(&wrong),
            Err(ProtocolError::InvalidFragments)
        ));
        let mut reassembler = Reassembler::default();
        assert!(reassembler.push(&parts[0]).unwrap().is_none());
        assert!(reassembler.push(&parts[1]).unwrap().is_none());
        assert_eq!(reassembler.push(&parts[2]).unwrap().unwrap(), original);
    }

    #[test]
    fn message_round_trip_and_limits() {
        let msg = WireMessage::Hello {
            protocol: 1,
            device_id: DeviceId([1; 16]),
            name: "电脑".into(),
            epoch: [1, 2],
        };
        let bytes = encode(&msg).unwrap();
        assert_eq!(decode::<WireMessage>(&bytes).unwrap(), msg);
        let too_large = WireMessage::Text {
            event_id: [0; 16],
            version: Version::initial(1, DeviceId([0; 16])),
            text: "a".repeat(MAX_TEXT_BYTES + 1),
        };
        assert!(matches!(too_large.validate(), Err(ProtocolError::TooLarge)));
    }
}
