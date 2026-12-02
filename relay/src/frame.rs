//! Control port framing: `u32 big-endian length N (1..=65536) | N bytes UTF-8 JSON`.

use std::fmt;
use std::io;

use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum frame payload length in bytes.
pub const MAX_FRAME_LEN: usize = 65536;

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    /// N = 0 or N > 65536.
    BadLength(u32),
    /// Payload is not valid JSON / not a valid message.
    BadJson(String),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "io error: {e}"),
            FrameError::BadLength(n) => write!(f, "invalid frame length {n}"),
            FrameError::BadJson(e) => write!(f, "invalid frame payload: {e}"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        FrameError::Io(e)
    }
}

/// Reads one frame payload. Returns `Ok(None)` on a clean EOF at a frame boundary.
///
/// Reads exactly the frame bytes and nothing more, so the stream can carry raw bytes
/// afterwards (work connections).
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<Vec<u8>>, FrameError> {
    let mut len = [0u8; 4];
    if r.read(&mut len[..1]).await? == 0 {
        return Ok(None);
    }
    r.read_exact(&mut len[1..]).await?;
    let n = u32::from_be_bytes(len);
    if n == 0 || n as usize > MAX_FRAME_LEN {
        return Err(FrameError::BadLength(n));
    }
    let mut buf = vec![0u8; n as usize];
    r.read_exact(&mut buf).await?;
    Ok(Some(buf))
}

/// Serializes `msg` as JSON and encodes it as one frame.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, FrameError> {
    let json = serde_json::to_vec(msg).map_err(|e| FrameError::BadJson(e.to_string()))?;
    if json.is_empty() || json.len() > MAX_FRAME_LEN {
        return Err(FrameError::BadLength(json.len() as u32));
    }
    let mut out = Vec::with_capacity(4 + json.len());
    out.extend_from_slice(&(json.len() as u32).to_be_bytes());
    out.extend_from_slice(&json);
    Ok(out)
}

/// Writes one frame (single `write_all`) and flushes.
pub async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    w: &mut W,
    msg: &T,
) -> Result<(), FrameError> {
    let buf = encode_frame(msg)?;
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip() {
        let buf = encode_frame(&serde_json::json!({"type":"ping"})).unwrap();
        assert_eq!(&buf[..4], &(15u32).to_be_bytes());
        let mut r = &buf[..];
        assert_eq!(
            read_frame(&mut r).await.unwrap().unwrap(),
            br#"{"type":"ping"}"#
        );
        assert!(read_frame(&mut r).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_bad_lengths() {
        let mut r = &[0u8, 0, 0, 0][..];
        assert!(matches!(
            read_frame(&mut r).await,
            Err(FrameError::BadLength(0))
        ));
        let big = (MAX_FRAME_LEN as u32 + 1).to_be_bytes();
        let mut r = &big[..];
        assert!(matches!(
            read_frame(&mut r).await,
            Err(FrameError::BadLength(_))
        ));
    }

    #[tokio::test]
    async fn max_length_ok_and_truncated_is_error() {
        let mut buf = (MAX_FRAME_LEN as u32).to_be_bytes().to_vec();
        buf.extend(std::iter::repeat_n(b' ', MAX_FRAME_LEN));
        let mut r = &buf[..];
        assert_eq!(
            read_frame(&mut r).await.unwrap().unwrap().len(),
            MAX_FRAME_LEN
        );
        let mut r = &[0u8, 0, 0, 5, b'{'][..];
        assert!(matches!(read_frame(&mut r).await, Err(FrameError::Io(_))));
    }

    #[tokio::test]
    async fn does_not_over_read() {
        let mut buf = encode_frame(&serde_json::json!({"type":"accept"})).unwrap();
        buf.extend_from_slice(b"RAW");
        let mut r = &buf[..];
        read_frame(&mut r).await.unwrap().unwrap();
        assert_eq!(r, b"RAW");
    }
}
