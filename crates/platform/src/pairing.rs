use lanclip_core::{
    crypto::{fingerprint, finish_pairing, start_pairing, PairChannel, PairRole, PairTranscript},
    DeviceId, PairRequestInfo, PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::net::TcpStream;

use crate::net::{write_pair_prelude, PRELUDE_MAGIC};
use lanclip_core::protocol::{read_frame, write_frame, ProtocolError};

const MAX_PAIR_FRAME: usize = 16 * 1024;
const MAX_PAIR_NAME: usize = 64;

#[derive(Debug, Error)]
pub enum PairingError {
    #[error("配对连接失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("配对协议错误：{0}")]
    Protocol(#[from] ProtocolError),
    #[error("配对密钥协商失败")]
    Crypto(#[from] lanclip_core::crypto::CryptoError),
    #[error("对方拒绝了配对")]
    Rejected,
    #[error("配对消息格式无效")]
    InvalidMessage,
    #[error("配对码错误或已失效")]
    Authentication,
}

#[derive(Serialize, Deserialize)]
enum PairFrame {
    Start {
        version: u16,
        public_key: [u8; 32],
        nonce: [u8; 32],
        spake: Vec<u8>,
    },
    Reply {
        version: u16,
        public_key: [u8; 32],
        nonce: [u8; 32],
        spake: Vec<u8>,
    },
    Auth {
        ciphertext: Vec<u8>,
    },
    Decision {
        ciphertext: Vec<u8>,
    },
}

#[derive(Clone, Debug)]
pub struct PairOutcome {
    pub peer_id: DeviceId,
    pub public_key: [u8; 32],
    pub name: String,
    pub psk: [u8; 32],
    pub address: String,
}

pub struct PairResponder {
    stream: TcpStream,
    channel: PairChannel,
    peer_name: String,
    peer_public: [u8; 32],
    peer_id: DeviceId,
    address: String,
}

impl PairResponder {
    pub fn info(&self) -> PairRequestInfo {
        PairRequestInfo {
            name: self.peer_name.clone(),
            fingerprint: fingerprint(&self.peer_public),
            address: self.address.clone(),
        }
    }
    pub fn peer_id(&self) -> DeviceId {
        self.peer_id
    }
    pub async fn decide(mut self, accept: bool) -> Result<PairOutcome, PairingError> {
        let sealed = self
            .channel
            .seal(PairRole::Responder, &[u8::from(accept)])
            .map_err(map_auth)?;
        send_plain(
            &mut self.stream,
            &PairFrame::Decision { ciphertext: sealed },
        )
        .await?;
        if !accept {
            return Err(PairingError::Rejected);
        }
        Ok(PairOutcome {
            peer_id: self.peer_id,
            public_key: self.peer_public,
            name: self.peer_name,
            psk: self.channel.psk,
            address: self.address,
        })
    }
}

/// Runs the responder half up to the point where a human must consent.
pub async fn pair_accept(
    mut stream: TcpStream,
    own_public: [u8; 32],
    own_name: &str,
    code: &str,
    address: String,
) -> Result<PairResponder, PairingError> {
    let PairFrame::Start {
        version,
        public_key: a_pub,
        nonce: a_nonce,
        spake: a_spake,
    } = recv_plain(&mut stream).await?
    else {
        return Err(PairingError::InvalidMessage);
    };
    if version != PROTOCOL_VERSION || a_spake.len() > 1024 {
        return Err(PairingError::InvalidMessage);
    }
    let b_start = start_pairing(code, own_public).map_err(map_auth)?;
    send_plain(
        &mut stream,
        &PairFrame::Reply {
            version: PROTOCOL_VERSION,
            public_key: b_start.public_key,
            nonce: b_start.nonce,
            spake: b_start.spake_message.clone(),
        },
    )
    .await?;
    let base = PairTranscript {
        initiator_public: a_pub,
        responder_public: b_start.public_key,
        initiator_nonce: a_nonce,
        responder_nonce: b_start.nonce,
        initiator_spake: a_spake.clone(),
        responder_spake: b_start.spake_message.clone(),
    };
    let (mut channel, _) = finish_pairing(b_start, &a_spake, false, base).map_err(map_auth)?;
    let peer_name = recv_name(&mut stream, &mut channel, PairRole::Initiator).await?;
    send_name(&mut stream, &mut channel, PairRole::Responder, own_name).await?;
    Ok(PairResponder {
        stream,
        channel,
        peer_name,
        peer_public: a_pub,
        peer_id: DeviceId::derive(&a_pub),
        address,
    })
}

/// Runs the initiator half. It returns only after the responder explicitly accepted.
pub async fn pair_dial(
    mut stream: TcpStream,
    own_public: [u8; 32],
    own_name: &str,
    code: &str,
    address: String,
) -> Result<PairOutcome, PairingError> {
    write_pair_prelude(&mut stream).await?;
    let a_start = start_pairing(code, own_public).map_err(map_auth)?;
    send_plain(
        &mut stream,
        &PairFrame::Start {
            version: PROTOCOL_VERSION,
            public_key: a_start.public_key,
            nonce: a_start.nonce,
            spake: a_start.spake_message.clone(),
        },
    )
    .await?;
    let PairFrame::Reply {
        version,
        public_key: b_pub,
        nonce: b_nonce,
        spake: b_spake,
    } = recv_plain(&mut stream).await?
    else {
        return Err(PairingError::InvalidMessage);
    };
    if version != PROTOCOL_VERSION {
        return Err(PairingError::InvalidMessage);
    }
    let base = PairTranscript {
        initiator_public: a_start.public_key,
        responder_public: b_pub,
        initiator_nonce: a_start.nonce,
        responder_nonce: b_nonce,
        initiator_spake: a_start.spake_message.clone(),
        responder_spake: b_spake.clone(),
    };
    let (mut channel, _) = finish_pairing(a_start, &b_spake, true, base).map_err(map_auth)?;
    send_name(&mut stream, &mut channel, PairRole::Initiator, own_name).await?;
    let peer_name = recv_name(&mut stream, &mut channel, PairRole::Responder).await?;
    let PairFrame::Decision { ciphertext } = recv_plain(&mut stream).await? else {
        return Err(PairingError::InvalidMessage);
    };
    let decision = channel
        .open(PairRole::Responder, &ciphertext)
        .map_err(map_auth)?;
    if decision != [1] {
        return Err(PairingError::Rejected);
    }
    Ok(PairOutcome {
        peer_id: DeviceId::derive(&b_pub),
        public_key: b_pub,
        name: peer_name,
        psk: channel.psk,
        address,
    })
}

fn map_auth(_: lanclip_core::crypto::CryptoError) -> PairingError {
    PairingError::Authentication
}

async fn send_plain(stream: &mut TcpStream, frame: &PairFrame) -> Result<(), PairingError> {
    let bytes = postcard::to_allocvec(frame).map_err(|_| PairingError::InvalidMessage)?;
    write_frame(stream, &bytes, MAX_PAIR_FRAME).await?;
    Ok(())
}

async fn recv_plain(stream: &mut TcpStream) -> Result<PairFrame, PairingError> {
    let bytes = read_frame(stream, MAX_PAIR_FRAME).await?;
    postcard::from_bytes(&bytes).map_err(|_| PairingError::InvalidMessage)
}

async fn send_name(
    stream: &mut TcpStream,
    channel: &mut PairChannel,
    role: PairRole,
    name: &str,
) -> Result<(), PairingError> {
    let name = clean_name(name).ok_or(PairingError::InvalidMessage)?;
    let payload = postcard::to_allocvec(&name).map_err(|_| PairingError::InvalidMessage)?;
    let sealed = channel.seal(role, &payload).map_err(map_auth)?;
    send_plain(stream, &PairFrame::Auth { ciphertext: sealed }).await?;
    Ok(())
}

async fn recv_name(
    stream: &mut TcpStream,
    channel: &mut PairChannel,
    sender: PairRole,
) -> Result<String, PairingError> {
    let PairFrame::Auth { ciphertext } = recv_plain(stream).await? else {
        return Err(PairingError::InvalidMessage);
    };
    if ciphertext.len() > MAX_PAIR_FRAME {
        return Err(PairingError::InvalidMessage);
    }
    let payload = channel.open(sender, &ciphertext).map_err(map_auth)?;
    let name: String = postcard::from_bytes(&payload).map_err(|_| PairingError::InvalidMessage)?;
    clean_name(&name).ok_or(PairingError::InvalidMessage)
}

fn clean_name(name: &str) -> Option<String> {
    let value: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_PAIR_NAME)
        .collect();
    let value = value.trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Verifies the five-byte prelude prefix without consuming it. Kept here to allow simple unit tests.
pub fn is_prelude(bytes: &[u8]) -> bool {
    bytes.starts_with(PRELUDE_MAGIC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pair_frames_round_trip() {
        let frame = PairFrame::Start {
            version: 1,
            public_key: [1; 32],
            nonce: [2; 32],
            spake: vec![3; 33],
        };
        let bytes = postcard::to_allocvec(&frame).unwrap();
        let PairFrame::Start { version, .. } = postcard::from_bytes(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(version, 1);
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn pair_over_tcp_rejects_bad_code_and_accepts_good_code() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let a_pub = [3u8; 32];
        let b_pub = [4u8; 32];
        let server = tokio::spawn(async move {
            let (mut stream, peer) = listener.accept().await.unwrap();
            assert!(matches!(
                crate::net::read_prelude(&mut stream).await.unwrap(),
                crate::net::Prelude::Pair
            ));
            let responder = pair_accept(stream, a_pub, "Mac", "ABC12345", peer.to_string())
                .await
                .unwrap();
            responder.decide(true).await.unwrap()
        });
        let stream = TcpStream::connect(addr).await.unwrap();
        let outcome = pair_dial(stream, b_pub, "PC", "ABC12345", addr.to_string())
            .await
            .unwrap();
        assert_eq!(outcome.name, "Mac");
        assert_eq!(outcome.psk.len(), 32);
        let server = server.await.unwrap();
        assert_eq!(server.name, "PC");
        assert_eq!(server.psk, outcome.psk);
        assert_eq!(server.peer_id, DeviceId::derive(&b_pub));
    }

    #[tokio::test]
    async fn pair_over_tcp_rejects_wrong_code() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, peer) = listener.accept().await.unwrap();
            let _ = crate::net::read_prelude(&mut stream).await;
            let result = pair_accept(stream, [3u8; 32], "Mac", "ABC12345", peer.to_string()).await;
            assert!(matches!(result, Err(PairingError::Authentication)));
        });
        let stream = TcpStream::connect(addr).await.unwrap();
        let result = pair_dial(stream, [4u8; 32], "PC", "WRONG000", addr.to_string()).await;
        assert!(result.is_err());
        server.await.unwrap();
    }
}
