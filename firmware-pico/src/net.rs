//! TCP on the tailnet for the services: the node's stack (tailnet's
//! `NetCore`) is polled, so these wait by looking again when the node says
//! that packets went through it, and every few milliseconds besides: the
//! node's signal reaches one of the waiting tasks only.

use crate::node;
use embassy_futures::select::select;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use tailnet::netstack::{ConnId, ListenerId};

static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The node's stack changed: look at the connections again.
pub fn wake() {
    WAKE.signal(());
}

/// Waits until it is worth looking again.
async fn look() {
    select(WAKE.wait(), Timer::after(Duration::from_millis(5))).await;
}

/// Listens on `port`, once the node runs.
pub async fn listen(port: u16) -> ListenerId {
    loop {
        if let Some(Some(l)) = node::with_net(|n| n.listen(port)) {
            return l;
        }
        Timer::after(Duration::from_secs(1)).await;
    }
}

/// The next client, once its handshake is done.
pub async fn accept(listener: ListenerId) -> Conn {
    loop {
        if let Some(Some((id, peer))) = node::with_net(|n| n.accept(listener)) {
            log::info!("net: client {peer}");
            let conn = Conn(id);
            // The stack takes and gives data only after the handshake.
            let deadline = Instant::now() + Duration::from_secs(10);
            while conn.status().is_some_and(|s| s.connecting) && Instant::now() < deadline {
                look().await;
            }
            return conn;
        }
        look().await;
    }
}

/// A client's connection. [`Conn::close`] ends it; one that is dropped
/// stays in the stack.
pub struct Conn(ConnId);

/// Why a read ended without data.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// The client closed its side, or the connection is gone.
    Closed,
    /// Nothing arrived in the time given.
    Idle,
}

impl Conn {
    fn status(&self) -> Option<tailnet::netstack::ConnStatus> {
        node::with_net(|n| n.status(self.0))
    }

    /// Reads what has arrived, waiting up to `idle` for the first byte.
    pub async fn read(&self, buf: &mut [u8], idle: Duration) -> Result<usize, End> {
        let deadline = Instant::now() + idle;
        loop {
            let (n, over) = node::with_net(|net| {
                let n = net.recv(self.0, buf);
                let st = net.status(self.0);
                (n, st.closed || !st.may_recv)
            })
            .ok_or(End::Closed)?;
            if n > 0 {
                return Ok(n);
            }
            if over {
                return Err(End::Closed);
            }
            if Instant::now() >= deadline {
                return Err(End::Idle);
            }
            look().await;
        }
    }

    /// Queues all of `data`; false when the connection ended first.
    pub async fn write_all(&self, mut data: &[u8]) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !data.is_empty() {
            let Some((n, closed)) =
                node::with_net(|net| (net.send(self.0, data), net.status(self.0).closed))
            else {
                return false;
            };
            data = &data[n..];
            if closed || Instant::now() >= deadline {
                return false;
            }
            if n == 0 {
                look().await;
            }
        }
        true
    }

    /// Closes our side, waits for the end (a few seconds at most) and
    /// forgets the connection.
    pub async fn close(self) {
        node::with_net(|n| n.close(self.0));
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.status().is_some_and(|s| !s.closed) && Instant::now() < deadline {
            look().await;
        }
        node::with_net(|n| {
            if !n.status(self.0).closed {
                n.abort(self.0);
            }
            n.remove(self.0);
        });
    }
}
