//! Public port: Minecraft players, routed by the hostname in the Handshake packet.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tracing::{debug, info};

use crate::Shared;
use crate::control::truncate;
use crate::mc::{
    self, HandshakeRead, login_disconnect_packet, match_label, normalize_host, pong_packet,
    read_handshake, read_packet, unknown_host_status_packet,
};
use crate::messages::RelayMessage;
use crate::registry::{PendingError, SessionRef};
use crate::timeouts;

/// Max hostname length written to logs.
const MAX_HOST_LOG_LEN: usize = 80;
/// Status-state packets we answer are tiny (request: 1 byte, ping: 9 bytes).
const MAX_STATUS_PACKET_LEN: usize = 16;
/// After sending a login disconnect, read and discard client data for at most this long so
/// closing does not reset the connection before the client reads the reason.
const DISCONNECT_LINGER: Duration = Duration::from_secs(1);

pub(crate) async fn handle_player(mut stream: TcpStream, peer: SocketAddr, shared: Arc<Shared>) {
    let _ = stream.set_nodelay(true);
    let hs = match timeout(timeouts::HANDSHAKE, read_handshake(&mut stream)).await {
        Err(_) => {
            debug!(remote = %peer, "handshake timeout");
            return;
        }
        Ok(Err(e)) => {
            debug!(remote = %peer, error = %e, "bad handshake");
            return;
        }
        Ok(Ok(hs)) => hs,
    };
    let host = normalize_host(&hs.handshake.server_address);
    let session = match_label(&host, &shared.base_domain).and_then(|l| shared.registry.lookup(l));
    let next_state = hs.handshake.next_state;
    info!(
        remote = %peer,
        host = ?truncate(&host, MAX_HOST_LOG_LEN),
        next_state,
        "player connected"
    );
    match session {
        Some(s) => route(stream, peer, hs, s, &shared).await,
        None => {
            info!(remote = %peer, next_state, "unknown host");
            unknown_host(stream, &hs).await;
        }
    }
}

async fn route(
    mut player: TcpStream,
    peer: SocketAddr,
    hs: HandshakeRead,
    session: SessionRef,
    shared: &Shared,
) {
    let label = &session.label;
    let (work_tx, work_rx) = oneshot::channel();
    let conn_id = match shared.registry.add_pending(label, work_tx) {
        Ok(id) => id,
        Err(e) => {
            let reason = match e {
                PendingError::NoSession => "session ended",
                PendingError::TooManyPending => "too many pending connections",
            };
            info!(label = %label, remote = %peer, reason, "player dropped");
            return;
        }
    };
    let incoming = RelayMessage::Incoming {
        conn_id: conn_id.clone(),
        remote_addr: peer.to_string(),
    };
    if session.tx.try_send(incoming).is_err() {
        shared.registry.remove_pending(&conn_id);
        info!(label = %label, remote = %peer, reason = "control queue full or closed", "player dropped");
        return;
    }
    info!(label = %label, remote = %peer, "player routed, waiting for host");

    let work = tokio::select! {
        _ = session.cancel.cancelled() => None,
        r = timeout(timeouts::ACCEPT, work_rx) => match r {
            Ok(Ok(w)) => Some(w),
            Ok(Err(_)) => None,
            Err(_) => {
                shared.registry.remove_pending(&conn_id);
                info!(label = %label, remote = %peer, reason = "host did not accept in time", "player dropped");
                return;
            }
        },
    };
    let Some(mut work) = work else {
        shared.registry.remove_pending(&conn_id);
        info!(label = %label, remote = %peer, reason = "session ended", "player dropped");
        return;
    };

    let result = tokio::select! {
        _ = session.cancel.cancelled() => Err("session ended".to_string()),
        r = async {
            work.write_all(&hs.raw).await?;
            copy_bidirectional(&mut player, &mut work).await
        } => r.map_err(|e| e.to_string()),
    };
    match result {
        Ok((up, down)) => info!(
            label = %label,
            remote = %peer,
            bytes_to_host = up + hs.raw.len() as u64,
            bytes_to_player = down,
            "player disconnected"
        ),
        Err(reason) => info!(label = %label, remote = %peer, reason = %reason, "player dropped"),
    }
}

async fn unknown_host(stream: TcpStream, hs: &HandshakeRead) {
    match hs.handshake.next_state {
        1 => {
            if let Err(e) = status_reply(stream, hs.leftover()).await {
                debug!(error = %e, "unknown-host status exchange ended");
            }
        }
        _ => login_disconnect(stream).await,
    }
}

/// Answers Status Request with a "no server here" response and echoes the Ping.
async fn status_reply(mut stream: TcpStream, leftover: &[u8]) -> Result<(), mc::McError> {
    let (rd, mut wr) = stream.split();
    let mut rd = leftover.chain(rd);
    let mut responded = false;
    loop {
        let (id, body) = timeout(
            timeouts::STATUS_READ,
            read_packet(&mut rd, MAX_STATUS_PACKET_LEN),
        )
        .await
        .map_err(|_| mc::McError::Eof)??;
        match id {
            0x00 if !responded && body.is_empty() => {
                write_reply(&mut wr, &unknown_host_status_packet()).await?;
                responded = true;
            }
            0x01 if body.len() == 8 => {
                let payload: [u8; 8] = body.try_into().expect("length checked");
                write_reply(&mut wr, &pong_packet(&payload)).await?;
                break;
            }
            other => return Err(mc::McError::BadPacketId(other)),
        }
    }
    let _ = wr.shutdown().await;
    Ok(())
}

async fn write_reply<W: AsyncWriteExt + Unpin>(w: &mut W, buf: &[u8]) -> std::io::Result<()> {
    timeout(timeouts::REPLY_WRITE, w.write_all(buf))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
}

async fn login_disconnect(mut stream: TcpStream) {
    let pkt = login_disconnect_packet(
        "No Minecraft server is hosted at this address. Check the address or ask the host to open the world again.",
    );
    if write_reply(&mut stream, &pkt).await.is_err() {
        return;
    }
    let _ = stream.shutdown().await;
    let _ = timeout(DISCONNECT_LINGER, async {
        let mut buf = [0u8; 512];
        while let Ok(n) = stream.read(&mut buf).await {
            if n == 0 {
                break;
            }
        }
    })
    .await;
}
