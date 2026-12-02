//! lanrelay relay server library. See PROTOCOL.md for the wire protocol.

pub mod config;
pub mod control;
pub mod frame;
pub mod mc;
pub mod messages;
pub mod names;
pub mod public;
pub mod registry;

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

pub use config::Config;
use registry::{Limits, Registry};

/// Timeouts from PROTOCOL.md.
pub mod timeouts {
    use std::time::Duration;
    /// Control port: first frame must arrive within this time.
    pub const FIRST_FRAME: Duration = Duration::from_secs(10);
    /// Control connection: closed after this long without any frame.
    pub const CONTROL_IDLE: Duration = Duration::from_secs(30);
    /// Public port: handshake must be complete within this time.
    pub const HANDSHAKE: Duration = Duration::from_secs(5);
    /// Host must open the work connection within this time after `incoming`.
    pub const ACCEPT: Duration = Duration::from_secs(10);
    /// Per-read timeout while answering unknown-host status requests.
    pub const STATUS_READ: Duration = Duration::from_secs(5);
    /// Upper bound for writing small replies (errors, disconnects).
    pub const REPLY_WRITE: Duration = Duration::from_secs(5);
}

/// State shared by all connection tasks.
pub(crate) struct Shared {
    pub registry: Registry,
    /// Normalized base domain.
    pub base_domain: String,
    /// Accepted tokens; empty = open relay.
    pub tokens: Vec<String>,
}

/// A running relay.
pub struct RelayHandle {
    public_addr: SocketAddr,
    control_addr: SocketAddr,
    shutdown: CancellationToken,
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl RelayHandle {
    pub fn public_addr(&self) -> SocketAddr {
        self.public_addr
    }

    pub fn control_addr(&self) -> SocketAddr {
        self.control_addr
    }

    /// Number of live host sessions.
    pub fn session_count(&self) -> usize {
        self.shared.registry.session_count()
    }

    /// Stops accepting connections and ends all sessions.
    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }

    /// Waits until the listeners stop (after `shutdown`, or forever).
    pub async fn wait(self) {
        for t in self.tasks {
            let _ = t.await;
        }
    }
}

/// Binds both listeners and starts serving. Returns once the sockets are bound.
pub async fn run(config: Config) -> io::Result<RelayHandle> {
    let base_domain = config
        .normalized_base_domain()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let tokens = config.normalized_tokens();
    let shared = Arc::new(Shared {
        registry: Registry::new(Limits {
            max_sessions: config.max_sessions,
            max_sessions_per_ip: config.max_sessions_per_ip,
            max_pending_per_session: config.max_pending_per_session,
        }),
        base_domain,
        tokens,
    });

    let public = TcpListener::bind(config.public_bind).await?;
    let control = TcpListener::bind(config.control_bind).await?;
    let public_addr = public.local_addr()?;
    let control_addr = control.local_addr()?;
    let shutdown = CancellationToken::new();

    info!(
        public = %public_addr,
        control = %control_addr,
        base_domain = %shared.base_domain,
        open_relay = shared.tokens.is_empty(),
        "relay listening"
    );

    let tasks = vec![
        tokio::spawn(accept_loop(
            public,
            shutdown.clone(),
            shared.clone(),
            "public",
            |s, peer, shared, _shutdown| public::handle_player(s, peer, shared),
        )),
        tokio::spawn(accept_loop(
            control,
            shutdown.clone(),
            shared.clone(),
            "control",
            control::handle_connection,
        )),
    ];

    Ok(RelayHandle {
        public_addr,
        control_addr,
        shutdown,
        shared,
        tasks,
    })
}

async fn accept_loop<F, Fut>(
    listener: TcpListener,
    shutdown: CancellationToken,
    shared: Arc<Shared>,
    name: &'static str,
    handler: F,
) where
    F: Fn(TcpStream, SocketAddr, Arc<Shared>, CancellationToken) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    loop {
        let accepted = tokio::select! {
            _ = shutdown.cancelled() => break,
            r = listener.accept() => r,
        };
        match accepted {
            Ok((stream, peer)) => {
                let fut = handler(stream, peer, shared.clone(), shutdown.clone());
                let shutdown = shutdown.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = shutdown.cancelled() => {}
                        _ = fut => {}
                    }
                });
            }
            Err(e) => {
                // e.g. EMFILE; back off instead of spinning.
                warn!(listener = name, error = %e, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}
