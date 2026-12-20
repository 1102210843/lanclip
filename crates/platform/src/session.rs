use lanclip_core::{
    crypto::{build_noise_initiator, build_noise_responder, CryptoError, DeviceIdentity},
    protocol::{
        decode, encode, read_frame, write_frame, Fragmenter, ProtocolError, Reassembler,
        WireMessage, MAX_HELLO_NAME_BYTES, MAX_NOISE_FRAME,
    },
    PeerRecord, PROTOCOL_VERSION,
};
use snow::{HandshakeState, TransportState};
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::{
    net::tcp::{OwnedReadHalf, OwnedWriteHalf},
    net::TcpStream,
};

use crate::net::write_session_prelude;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("网络连接失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("会话协议错误：{0}")]
    Protocol(#[from] ProtocolError),
    #[error("加密会话失败：{0}")]
    Crypto(#[from] CryptoError),
    #[error("对方身份与已配对公钥不符")]
    WrongIdentity,
    #[error("会话握手消息无效")]
    InvalidHello,
    #[error("Noise 会话失败：{0}")]
    Noise(#[from] snow::Error),
}

pub struct EstablishedSession {
    pub reader: OwnedReadHalf,
    pub writer: OwnedWriteHalf,
    pub transport: Arc<Mutex<TransportState>>,
    pub peer_name: String,
    /// Address of the socket that actually completed the handshake.
    pub peer_address: Option<std::net::SocketAddr>,
}

/// Initiates an authenticated, forward-secret Noise session. The prelude identity is only a hint.
pub async fn dial_session(
    mut stream: TcpStream,
    identity: &DeviceIdentity,
    own_name: &str,
    peer: &PeerRecord,
    psk: &[u8; 32],
) -> Result<EstablishedSession, SessionError> {
    let peer_public = peer
        .public_key_bytes()
        .map_err(|_| SessionError::InvalidHello)?;
    let peer_public: [u8; 32] = peer_public;
    write_session_prelude(&mut stream, identity.id()).await?;
    let mut hs = build_noise_initiator(identity.secret_bytes(), &peer_public, psk)?;
    handshake_initiator(&mut stream, &mut hs).await?;
    finish_session(stream, hs, identity, own_name, peer, psk).await
}

/// The caller has already consumed the five-byte prefix and claimed initiator id from the stream.
pub async fn accept_session(
    stream: TcpStream,
    identity: &DeviceIdentity,
    own_name: &str,
    peer: &PeerRecord,
    psk: &[u8; 32],
) -> Result<EstablishedSession, SessionError> {
    let peer_public = peer
        .public_key_bytes()
        .map_err(|_| SessionError::InvalidHello)?;
    let peer_public: [u8; 32] = peer_public;
    let mut hs = build_noise_responder(identity.secret_bytes(), &peer_public, psk)?;
    let mut stream = stream;
    handshake_responder(&mut stream, &mut hs).await?;
    finish_session(stream, hs, identity, own_name, peer, psk).await
}

async fn handshake_initiator(
    stream: &mut TcpStream,
    hs: &mut HandshakeState,
) -> Result<(), SessionError> {
    let mut out = vec![0u8; MAX_NOISE_FRAME];
    let len = hs.write_message(&[], &mut out)?;
    write_frame(stream, &out[..len], MAX_NOISE_FRAME).await?;
    let incoming = read_frame(stream, MAX_NOISE_FRAME).await?;
    hs.read_message(&incoming, &mut out)?;
    let len = hs.write_message(&[], &mut out)?;
    write_frame(stream, &out[..len], MAX_NOISE_FRAME).await?;
    Ok(())
}

async fn handshake_responder(
    stream: &mut TcpStream,
    hs: &mut HandshakeState,
) -> Result<(), SessionError> {
    let mut out = vec![0u8; MAX_NOISE_FRAME];
    let incoming = read_frame(stream, MAX_NOISE_FRAME).await?;
    hs.read_message(&incoming, &mut out)?;
    let len = hs.write_message(&[], &mut out)?;
    write_frame(stream, &out[..len], MAX_NOISE_FRAME).await?;
    let incoming = read_frame(stream, MAX_NOISE_FRAME).await?;
    hs.read_message(&incoming, &mut out)?;
    Ok(())
}

async fn finish_session(
    mut stream: TcpStream,
    hs: HandshakeState,
    identity: &DeviceIdentity,
    own_name: &str,
    peer: &PeerRecord,
    _psk: &[u8; 32],
) -> Result<EstablishedSession, SessionError> {
    let peer_public = peer
        .public_key_bytes()
        .map_err(|_| SessionError::InvalidHello)?;
    if hs.get_remote_static() != Some(peer_public.as_slice()) {
        return Err(SessionError::WrongIdentity);
    }
    let mut transport = hs.into_transport_mode()?;
    let mut fragmenter = Fragmenter::default();
    let mut reassembler = Reassembler::default();
    let hello = WireMessage::Hello {
        protocol: PROTOCOL_VERSION,
        device_id: identity.id(),
        name: own_name
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect(),
        epoch: [0, 0],
    };
    send_secure(&mut stream, &mut transport, &mut fragmenter, &hello).await?;
    let remote = recv_secure(&mut stream, &mut transport, &mut reassembler)
        .await?
        .ok_or(SessionError::InvalidHello)?;
    let peer_name = match remote {
        WireMessage::Hello {
            protocol,
            device_id,
            name,
            ..
        } => {
            if protocol != PROTOCOL_VERSION
                || device_id != peer.id
                || name.len() > MAX_HELLO_NAME_BYTES
            {
                return Err(SessionError::InvalidHello);
            }
            name.chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .trim()
                .chars()
                .take(64)
                .collect::<String>()
        }
        _ => return Err(SessionError::InvalidHello),
    };
    let peer_address = stream.peer_addr().ok();
    let (reader, writer) = stream.into_split();
    Ok(EstablishedSession {
        reader,
        writer,
        transport: Arc::new(Mutex::new(transport)),
        peer_name,
        peer_address,
    })
}

/// Application messages are serialized, split into bounded Noise frames, and encrypted in order.
pub fn encrypt_wire(
    transport: &mut TransportState,
    fragmenter: &mut Fragmenter,
    message: &WireMessage,
) -> Result<Vec<Vec<u8>>, SessionError> {
    message.validate()?;
    let bytes = encode(message)?;
    let parts = fragmenter.fragment(&bytes)?;
    let mut out = Vec::with_capacity(parts.len());
    let mut buffer = vec![0u8; MAX_NOISE_FRAME];
    for part in parts {
        if part.len() + 16 > MAX_NOISE_FRAME {
            return Err(SessionError::InvalidHello);
        }
        let len = transport.write_message(&part, &mut buffer)?;
        out.push(buffer[..len].to_vec());
    }
    Ok(out)
}

pub fn decrypt_wire(
    transport: &mut TransportState,
    reassembler: &mut Reassembler,
    ciphertext: &[u8],
) -> Result<Option<WireMessage>, SessionError> {
    if ciphertext.is_empty() || ciphertext.len() > MAX_NOISE_FRAME {
        return Err(SessionError::InvalidHello);
    }
    let mut plain = vec![0u8; MAX_NOISE_FRAME];
    let len = transport.read_message(ciphertext, &mut plain)?;
    let Some(serialized) = reassembler.push(&plain[..len])? else {
        return Ok(None);
    };
    let message: WireMessage = decode(&serialized)?;
    message.validate()?;
    Ok(Some(message))
}

async fn send_secure(
    stream: &mut TcpStream,
    transport: &mut TransportState,
    fragmenter: &mut Fragmenter,
    message: &WireMessage,
) -> Result<(), SessionError> {
    for ciphertext in encrypt_wire(transport, fragmenter, message)? {
        write_frame(stream, &ciphertext, MAX_NOISE_FRAME).await?;
    }
    Ok(())
}

async fn recv_secure(
    stream: &mut TcpStream,
    transport: &mut TransportState,
    reassembler: &mut Reassembler,
) -> Result<Option<WireMessage>, SessionError> {
    loop {
        let ciphertext = read_frame(stream, MAX_NOISE_FRAME).await?;
        if let Some(message) = decrypt_wire(transport, reassembler, &ciphertext)? {
            return Ok(Some(message));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanclip_core::crypto::DeviceIdentity;
    use lanclip_core::protocol::Fragmenter;
    use lanclip_core::PeerRecord;
    use tokio::net::TcpListener;

    fn peer(id: &DeviceIdentity, name: &str) -> PeerRecord {
        PeerRecord {
            id: id.id(),
            name: name.into(),
            public_key: id.public_hex(),
            addresses: vec![],
            enabled: true,
            paired_at: 0,
        }
    }

    #[tokio::test]
    async fn encrypted_session_handshake_and_message_over_tcp() {
        let a = DeviceIdentity::generate();
        let b = DeviceIdentity::generate();
        let psk = [9u8; 32];
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let b_clone = b.clone();
        let a_clone = a.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let prelude = crate::net::read_prelude(&mut stream).await.unwrap();
            assert!(
                matches!(prelude, crate::net::Prelude::Session { initiator } if initiator == a_clone.id())
            );
            accept_session(
                stream,
                &b_clone,
                "B-friend",
                &peer(&a_clone, "A-friend"),
                &psk,
            )
            .await
            .unwrap()
        });
        let stream = TcpStream::connect(addr).await.unwrap();
        let client = dial_session(stream, &a, "A-friend", &peer(&b, "B-friend"), &psk)
            .await
            .unwrap();
        let server = server.await.unwrap();
        assert_eq!(client.peer_name, "B-friend");
        assert_eq!(server.peer_name, "A-friend");
        let message = WireMessage::Text {
            event_id: [1; 16],
            version: lanclip_core::Version::initial(1, a.id()),
            text: "你好 LanClip".into(),
        };
        let frames = {
            let mut state = client.transport.lock().unwrap();
            encrypt_wire(&mut state, &mut Fragmenter::default(), &message).unwrap()
        };
        let ciphertext = frames[0].clone();
        let received = {
            let mut state = server.transport.lock().unwrap();
            decrypt_wire(&mut state, &mut Reassembler::default(), &ciphertext)
                .unwrap()
                .unwrap()
        };
        assert_eq!(received, message);
    }
}
