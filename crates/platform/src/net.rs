use lanclip_core::DeviceId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const PRELUDE_MAGIC: &[u8; 4] = b"LCP1";
pub const MODE_PAIR: u8 = 1;
pub const MODE_SESSION: u8 = 2;

#[derive(Clone, Debug)]
pub enum Prelude {
    Pair,
    Session { initiator: DeviceId },
}

pub async fn write_pair_prelude(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(PRELUDE_MAGIC).await?;
    stream.write_all(&[MODE_PAIR]).await?;
    stream.flush().await
}

pub async fn write_session_prelude(
    stream: &mut TcpStream,
    initiator: DeviceId,
) -> std::io::Result<()> {
    stream.write_all(PRELUDE_MAGIC).await?;
    stream.write_all(&[MODE_SESSION]).await?;
    stream.write_all(initiator.as_bytes()).await?;
    stream.flush().await
}

/// Reads the unencrypted selector. Callers must still authenticate the claimed identity through Noise.
pub async fn read_prelude(stream: &mut TcpStream) -> std::io::Result<Prelude> {
    let mut head = [0u8; 5];
    stream.read_exact(&mut head).await?;
    if &head[..4] != PRELUDE_MAGIC {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not a LanClip connection",
        ));
    }
    match head[4] {
        MODE_PAIR => Ok(Prelude::Pair),
        MODE_SESSION => {
            let mut id = [0u8; 16];
            stream.read_exact(&mut id).await?;
            Ok(Prelude::Session {
                initiator: DeviceId(id),
            })
        }
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unknown connection mode",
        )),
    }
}
