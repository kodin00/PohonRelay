//! Control port: control connections (`hello`) and work connections (`accept`).

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::Shared;
use crate::frame::{read_frame, write_frame};
use crate::messages::{ErrorCode, ModMessage, RelayMessage, parse_mod_message};
use crate::names::ct_eq;
use crate::timeouts;

/// Supported protocol version.
pub const PROTOCOL_VERSION: i64 = 1;
/// Max length of a token accepted for comparison.
const MAX_TOKEN_LEN: usize = 1024;
/// Max length of mod/mc version strings that get logged.
const MAX_VERSION_LOG_LEN: usize = 64;

pub(crate) async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    shared: Arc<Shared>,
    shutdown: CancellationToken,
) {
    // Frames of unknown type are ignored, but a hello/accept must still arrive within the
    // first-frame deadline.
    let deadline = Instant::now() + timeouts::FIRST_FRAME;
    let first = loop {
        match timeout_at(deadline, read_frame(&mut stream)).await {
            Err(_) => {
                debug!(peer = %peer, "control: no first frame within timeout");
                return;
            }
            Ok(Ok(None)) => return,
            Ok(Err(e)) => {
                debug!(peer = %peer, error = %e, "control: bad first frame");
                return;
            }
            Ok(Ok(Some(payload))) => match parse_mod_message(&payload) {
                Ok(Some(m)) => break m,
                Ok(None) => continue,
                Err(e) => {
                    debug!(peer = %peer, error = %e, "control: invalid first frame");
                    return;
                }
            },
        }
    };

    match first {
        ModMessage::Hello {
            protocol,
            token,
            mod_version,
            mc_version,
        } => {
            let versions = (
                mod_version.map(|v| truncate(&v, MAX_VERSION_LOG_LEN)),
                mc_version.map(|v| truncate(&v, MAX_VERSION_LOG_LEN)),
            );
            control_session(stream, peer, shared, shutdown, protocol, token, versions).await
        }
        ModMessage::Accept {
            session_id,
            conn_id,
        } => work_connection(stream, peer, &shared, &session_id, &conn_id),
        ModMessage::Ping {} => {
            debug!(peer = %peer, "control: ping before hello, closing");
        }
    }
}

fn work_connection(
    stream: TcpStream,
    peer: SocketAddr,
    shared: &Shared,
    session_id: &str,
    conn_id: &str,
) {
    match shared.registry.take_pending(session_id, conn_id) {
        Some(tx) => {
            let _ = stream.set_nodelay(true);
            if tx.send(stream).is_err() {
                debug!(peer = %peer, "work connection arrived after player left");
            }
        }
        None => {
            debug!(peer = %peer, "work connection does not match a pending connection");
        }
    }
}

fn token_ok(tokens: &[String], token: Option<&str>) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let Some(token) = token else {
        return false;
    };
    if token.len() > MAX_TOKEN_LEN {
        return false;
    }
    // Compare against every token without short-circuiting.
    tokens
        .iter()
        .fold(false, |ok, t| ok | ct_eq(t.as_bytes(), token.as_bytes()))
}

async fn send_error(stream: &mut TcpStream, code: ErrorCode, message: &str) {
    let msg = RelayMessage::Error {
        code,
        message: message.to_owned(),
    };
    let _ = timeout(timeouts::REPLY_WRITE, async {
        let _ = write_frame(stream, &msg).await;
        let _ = stream.shutdown().await;
    })
    .await;
}

async fn control_session(
    mut stream: TcpStream,
    peer: SocketAddr,
    shared: Arc<Shared>,
    shutdown: CancellationToken,
    protocol: i64,
    token: Option<String>,
    (mod_version, mc_version): (Option<String>, Option<String>),
) {
    let ip = peer.ip();
    if protocol != PROTOCOL_VERSION {
        info!(ip = %ip, protocol, "session rejected: unsupported protocol");
        send_error(
            &mut stream,
            ErrorCode::BadProtocol,
            "Unsupported protocol version",
        )
        .await;
        return;
    }
    if !token_ok(&shared.tokens, token.as_deref()) {
        warn!(ip = %ip, "session rejected: invalid token");
        send_error(&mut stream, ErrorCode::BadToken, "Invalid token").await;
        return;
    }

    let cancel = shutdown.child_token();
    // Pending connections are capped per session, so this only needs headroom for pongs.
    let (tx, rx) = mpsc::channel::<RelayMessage>(256);
    let reg = match shared.registry.register(ip, tx.clone(), cancel.clone()) {
        Ok(r) => r,
        Err(code) => {
            info!(ip = %ip, code = ?code, "session rejected");
            let message = match code {
                ErrorCode::TooManySessions => "Too many sessions from this address",
                ErrorCode::ServerFull => "Relay is full",
                _ => "Internal error",
            };
            send_error(&mut stream, code, message).await;
            return;
        }
    };
    let label = reg.label;
    let domain = format!("{label}.{}", shared.base_domain);
    let _ = stream.set_nodelay(true);
    let (mut rd, mut wr) = stream.into_split();

    // Welcome goes out before the writer task starts, so it precedes any `incoming`.
    let welcome = RelayMessage::Welcome {
        session_id: reg.session_id.clone(),
        domain: domain.clone(),
    };
    let welcomed = matches!(
        timeout(timeouts::REPLY_WRITE, write_frame(&mut wr, &welcome)).await,
        Ok(Ok(()))
    );
    if !welcomed {
        shared.registry.unregister(&label, &reg.session_id);
        debug!(ip = %ip, "failed to send welcome");
        return;
    }
    info!(
        label = %label,
        ip = %ip,
        mod_version = ?mod_version,
        mc_version = ?mc_version,
        "session started"
    );

    let writer = tokio::spawn(writer_task(wr, rx, cancel.clone()));

    let reason = loop {
        tokio::select! {
            _ = cancel.cancelled() => break "relay shutdown or write failure",
            r = timeout(timeouts::CONTROL_IDLE, read_frame(&mut rd)) => match r {
                Err(_) => break "keepalive timeout",
                Ok(Ok(None)) => break "control connection closed",
                Ok(Err(e)) => {
                    debug!(label = %label, error = %e, "control frame error");
                    break "invalid frame";
                }
                Ok(Ok(Some(payload))) => match parse_mod_message(&payload) {
                    Ok(Some(ModMessage::Ping {})) => {
                        if tx.try_send(RelayMessage::Pong).is_err() {
                            break "send queue full";
                        }
                    }
                    Ok(Some(other)) => {
                        debug!(label = %label, msg = ?msg_type(&other), "unexpected message");
                        break "unexpected message";
                    }
                    Ok(None) => {}
                    Err(e) => {
                        debug!(label = %label, error = %e, "invalid control message");
                        break "invalid message";
                    }
                },
            },
        }
    };

    // Cancelling closes every player connection of this session; unregister frees the label.
    cancel.cancel();
    shared.registry.unregister(&label, &reg.session_id);
    drop(tx);
    let _ = writer.await;
    info!(label = %label, ip = %ip, reason, "session ended");
}

fn msg_type(m: &ModMessage) -> &'static str {
    match m {
        ModMessage::Hello { .. } => "hello",
        ModMessage::Accept { .. } => "accept",
        ModMessage::Ping {} => "ping",
    }
}

async fn writer_task(
    mut wr: OwnedWriteHalf,
    mut rx: mpsc::Receiver<RelayMessage>,
    cancel: CancellationToken,
) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            m = rx.recv() => match m {
                Some(m) => {
                    if let Err(e) = write_frame(&mut wr, &m).await {
                        debug!(error = %e, "control write failed");
                        break;
                    }
                }
                None => break,
            },
        }
    }
    cancel.cancel();
    let _ = timeout(timeouts::REPLY_WRITE, wr.shutdown()).await;
}

/// Truncates to at most `max` bytes on a char boundary.
pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_check() {
        let none: Vec<String> = vec![];
        assert!(token_ok(&none, None));
        assert!(token_ok(&none, Some("anything")));
        let toks = vec!["a1".to_string(), "b2".to_string()];
        assert!(token_ok(&toks, Some("a1")));
        assert!(token_ok(&toks, Some("b2")));
        assert!(!token_ok(&toks, Some("c3")));
        assert!(!token_ok(&toks, Some("")));
        assert!(!token_ok(&toks, None));
    }

    #[test]
    fn truncate_char_boundary() {
        assert_eq!(truncate("héllo", 2), "h");
        assert_eq!(truncate("abc", 5), "abc");
    }
}
