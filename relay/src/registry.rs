//! Live sessions (by label and by session id) and pending player connections (by conn id).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::messages::{ErrorCode, RelayMessage};
use crate::names::{ct_eq, random_id, random_label};

/// How many random labels to try before giving up with `internal`.
const LABEL_ATTEMPTS: usize = 64;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_sessions: usize,
    pub max_sessions_per_ip: usize,
    pub max_pending_per_session: usize,
}

/// What other tasks need to talk to a session.
#[derive(Debug, Clone)]
pub struct SessionRef {
    pub label: String,
    /// Queue to the control connection writer.
    pub tx: mpsc::Sender<RelayMessage>,
    /// Cancelled when the session ends; player connections watch it.
    pub cancel: CancellationToken,
}

#[derive(Debug)]
pub struct Registered {
    pub label: String,
    pub session_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingError {
    NoSession,
    TooManyPending,
}

struct SessionEntry {
    session_id: String,
    ip: IpAddr,
    tx: mpsc::Sender<RelayMessage>,
    cancel: CancellationToken,
    pending: usize,
}

struct PendingEntry {
    label: String,
    session_id: String,
    work_tx: oneshot::Sender<TcpStream>,
}

#[derive(Default)]
struct Inner {
    /// label -> session
    sessions: HashMap<String, SessionEntry>,
    /// session_id -> label
    ids: HashMap<String, String>,
    per_ip: HashMap<IpAddr, usize>,
    /// conn_id -> pending player connection
    pending: HashMap<String, PendingEntry>,
}

pub struct Registry {
    limits: Limits,
    inner: Mutex<Inner>,
}

impl Registry {
    pub fn new(limits: Limits) -> Self {
        Registry {
            limits,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panic while holding the lock cannot leave the maps structurally invalid.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers a new session with a fresh unique label and session id.
    pub fn register(
        &self,
        ip: IpAddr,
        tx: mpsc::Sender<RelayMessage>,
        cancel: CancellationToken,
    ) -> Result<Registered, ErrorCode> {
        let mut g = self.lock();
        if g.sessions.len() >= self.limits.max_sessions {
            return Err(ErrorCode::ServerFull);
        }
        if g.per_ip.get(&ip).copied().unwrap_or(0) >= self.limits.max_sessions_per_ip {
            return Err(ErrorCode::TooManySessions);
        }
        let label = (0..LABEL_ATTEMPTS)
            .map(|_| random_label())
            .find(|l| !g.sessions.contains_key(l))
            .ok_or(ErrorCode::Internal)?;
        let session_id = (0..LABEL_ATTEMPTS)
            .map(|_| random_id())
            .find(|id| !g.ids.contains_key(id))
            .ok_or(ErrorCode::Internal)?;
        g.ids.insert(session_id.clone(), label.clone());
        *g.per_ip.entry(ip).or_insert(0) += 1;
        g.sessions.insert(
            label.clone(),
            SessionEntry {
                session_id: session_id.clone(),
                ip,
                tx,
                cancel,
                pending: 0,
            },
        );
        Ok(Registered { label, session_id })
    }

    /// Removes a session, frees its label and drops its pending player connections.
    pub fn unregister(&self, label: &str, session_id: &str) {
        let mut g = self.lock();
        let matches = g
            .sessions
            .get(label)
            .is_some_and(|s| s.session_id == session_id);
        if !matches {
            return;
        }
        let entry = g.sessions.remove(label).expect("checked above");
        g.ids.remove(&entry.session_id);
        if let Some(n) = g.per_ip.get_mut(&entry.ip) {
            *n -= 1;
            if *n == 0 {
                g.per_ip.remove(&entry.ip);
            }
        }
        g.pending.retain(|_, p| p.label != label);
        entry.cancel.cancel();
    }

    pub fn lookup(&self, label: &str) -> Option<SessionRef> {
        let g = self.lock();
        g.sessions.get(label).map(|s| SessionRef {
            label: label.to_owned(),
            tx: s.tx.clone(),
            cancel: s.cancel.clone(),
        })
    }

    /// Adds a pending player connection for `label`, returning its new conn id.
    pub fn add_pending(
        &self,
        label: &str,
        work_tx: oneshot::Sender<TcpStream>,
    ) -> Result<String, PendingError> {
        let mut g = self.lock();
        let max = self.limits.max_pending_per_session;
        let session = g.sessions.get(label).ok_or(PendingError::NoSession)?;
        if session.pending >= max {
            return Err(PendingError::TooManyPending);
        }
        let session_id = session.session_id.clone();
        let conn_id = loop {
            let id = random_id();
            if !g.pending.contains_key(&id) {
                break id;
            }
        };
        g.sessions.get_mut(label).expect("checked above").pending += 1;
        g.pending.insert(
            conn_id.clone(),
            PendingEntry {
                label: label.to_owned(),
                session_id,
                work_tx,
            },
        );
        Ok(conn_id)
    }

    fn remove_pending_locked(g: &mut Inner, conn_id: &str) -> Option<PendingEntry> {
        let p = g.pending.remove(conn_id)?;
        if let Some(s) = g.sessions.get_mut(&p.label) {
            s.pending = s.pending.saturating_sub(1);
        }
        Some(p)
    }

    /// Drops a pending connection (accept timeout, player gone).
    pub fn remove_pending(&self, conn_id: &str) {
        let mut g = self.lock();
        Self::remove_pending_locked(&mut g, conn_id);
    }

    /// Claims a pending connection for a work connection. Returns `None` (and leaves the
    /// entry untouched) unless both `conn_id` and `session_id` match.
    pub fn take_pending(
        &self,
        session_id: &str,
        conn_id: &str,
    ) -> Option<oneshot::Sender<TcpStream>> {
        let mut g = self.lock();
        let p = g.pending.get(conn_id)?;
        if !ct_eq(p.session_id.as_bytes(), session_id.as_bytes()) {
            return None;
        }
        Self::remove_pending_locked(&mut g, conn_id).map(|p| p.work_tx)
    }

    pub fn session_count(&self) -> usize {
        self.lock().sessions.len()
    }

    #[cfg(test)]
    fn pending_count(&self) -> usize {
        self.lock().pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(max_sessions: usize, per_ip: usize, pending: usize) -> Registry {
        Registry::new(Limits {
            max_sessions,
            max_sessions_per_ip: per_ip,
            max_pending_per_session: pending,
        })
    }

    fn add(r: &Registry, ip: &str) -> Result<Registered, ErrorCode> {
        let (tx, _rx) = mpsc::channel(1);
        r.register(ip.parse().unwrap(), tx, CancellationToken::new())
    }

    #[test]
    fn limits_and_unregister() {
        let r = reg(3, 2, 4);
        let a = add(&r, "10.0.0.1").unwrap();
        add(&r, "10.0.0.1").unwrap();
        assert_eq!(add(&r, "10.0.0.1").unwrap_err(), ErrorCode::TooManySessions);
        add(&r, "10.0.0.2").unwrap();
        assert_eq!(add(&r, "10.0.0.3").unwrap_err(), ErrorCode::ServerFull);
        assert!(r.lookup(&a.label).is_some());
        // wrong session id does not unregister
        r.unregister(&a.label, "nope");
        assert!(r.lookup(&a.label).is_some());
        r.unregister(&a.label, &a.session_id);
        assert!(r.lookup(&a.label).is_none());
        assert_eq!(r.session_count(), 2);
        add(&r, "10.0.0.1").unwrap();
    }

    #[test]
    fn pending_flow() {
        let r = reg(10, 10, 2);
        let s = add(&r, "10.0.0.1").unwrap();
        let (t1, _r1) = oneshot::channel();
        let (t2, _r2) = oneshot::channel();
        let (t3, _r3) = oneshot::channel();
        let c1 = r.add_pending(&s.label, t1).unwrap();
        let c2 = r.add_pending(&s.label, t2).unwrap();
        assert_eq!(
            r.add_pending(&s.label, t3).unwrap_err(),
            PendingError::TooManyPending
        );
        // wrong session id: rejected and entry kept
        assert!(r.take_pending(&"0".repeat(32), &c1).is_none());
        assert!(r.take_pending(&s.session_id, "unknown").is_none());
        assert!(r.take_pending(&s.session_id, &c1).is_some());
        assert!(r.take_pending(&s.session_id, &c1).is_none());
        r.remove_pending(&c2);
        assert_eq!(r.pending_count(), 0);
        let (t4, _r4) = oneshot::channel();
        let c4 = r.add_pending(&s.label, t4).unwrap();
        let cancel = r.lookup(&s.label).unwrap().cancel;
        r.unregister(&s.label, &s.session_id);
        assert!(cancel.is_cancelled());
        assert_eq!(r.pending_count(), 0);
        assert!(r.take_pending(&s.session_id, &c4).is_none());
        let (t5, _r5) = oneshot::channel();
        assert_eq!(
            r.add_pending(&s.label, t5).unwrap_err(),
            PendingError::NoSession
        );
    }
}
