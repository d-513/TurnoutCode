//! Length-prefixed `postcard` framing for iroh bi-streams (or any `AsyncRead`/`AsyncWrite`).
//!
//! Wire format: `u32` big-endian payload length, then `postcard` bytes.
//! iroh's `SendStream`/`RecvStream` implement tokio's `AsyncWrite`/`AsyncRead`.

use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum frame payload (16 MiB). Bulk data must use raw-byte streams instead.
pub const MAX_FRAME_LEN: u32 = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("postcard: {0}")]
    Codec(#[from] postcard::Error),
    #[error("frame too large: {0} bytes")]
    TooLarge(u32),
    /// Clean EOF before a new frame started.
    #[error("stream closed")]
    Closed,
}

pub async fn write_frame<W, T>(w: &mut W, msg: &T) -> Result<(), FrameError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = postcard::to_stdvec(msg)?;
    let len = u32::try_from(bytes.len()).map_err(|_| FrameError::TooLarge(u32::MAX))?;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(&bytes).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_frame<R, T>(r: &mut R) -> Result<T, FrameError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Err(FrameError::Closed),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len_buf);
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf).await?;
    Ok(postcard::from_bytes(&buf)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::StreamHeader;

    #[tokio::test]
    async fn frame_roundtrip_and_eof() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_frame(&mut a, &StreamHeader::Control).await.unwrap();
        drop(a);
        let h: StreamHeader = read_frame(&mut b).await.unwrap();
        assert_eq!(h, StreamHeader::Control);
        assert!(matches!(
            read_frame::<_, StreamHeader>(&mut b).await,
            Err(FrameError::Closed)
        ));
    }
}
