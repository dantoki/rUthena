//! Connections: limits, framing and flood protection.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use rusthena_protocol::frame::LengthTable;
use rusthena_protocol::{Bytes, BytesMut};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

const PACKETS_PER_SECOND: f64 = 100.0;
const PACKET_BURST: f64 = 300.0;
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

/// Counts open connections, in total and per address.
pub struct Limits {
    total: usize,
    per_ip: usize,
    open: Mutex<HashMap<IpAddr, usize>>,
}

pub struct Permit {
    limits: Arc<Limits>,
    ip: IpAddr,
}

impl Limits {
    pub fn new(total: usize, per_ip: usize) -> Arc<Self> {
        Arc::new(Self { total, per_ip, open: Mutex::default() })
    }

    pub fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<Permit> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let total: usize = open.values().sum();
        let count = open.get(&ip).copied().unwrap_or(0);
        if total >= self.total || count >= self.per_ip {
            return None;
        }
        open.insert(ip, count + 1);
        Some(Permit { limits: self.clone(), ip })
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut open = self.limits.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = open.get_mut(&self.ip) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.ip);
            }
        }
    }
}

pub struct PacketReader {
    stream: OwnedReadHalf,
    lengths: Arc<LengthTable>,
    buf: BytesMut,
    tokens: f64,
    refilled: Instant,
}

impl PacketReader {
    /// `None` means the client closed the connection.
    pub async fn next(&mut self, timeout: Duration) -> anyhow::Result<Option<Bytes>> {
        let read = async {
            loop {
                if let Some(packet) = self.lengths.next(&mut self.buf)? {
                    self.spend()?;
                    return Ok(Some(packet));
                }
                if self.stream.read_buf(&mut self.buf).await? == 0 {
                    return Ok(None);
                }
            }
        };
        tokio::time::timeout(timeout, read).await.context("timed out")?
    }

    fn spend(&mut self) -> anyhow::Result<()> {
        let now = Instant::now();
        let earned = now.duration_since(self.refilled).as_secs_f64() * PACKETS_PER_SECOND;
        self.tokens = (self.tokens + earned).min(PACKET_BURST) - 1.0;
        self.refilled = now;
        if self.tokens < 0.0 {
            bail!("too many packets");
        }
        Ok(())
    }
}

pub struct PacketWriter(OwnedWriteHalf);

impl PacketWriter {
    pub async fn send(&mut self, packets: impl IntoIterator<Item = Bytes>) -> anyhow::Result<()> {
        let mut out = BytesMut::new();
        packets.into_iter().for_each(|p| out.extend_from_slice(&p));
        self.write(&out).await
    }

    pub async fn write(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        tokio::time::timeout(WRITE_TIMEOUT, self.0.write_all(bytes)).await.context("client stopped reading")??;
        Ok(())
    }

    pub async fn close(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(2), self.0.shutdown()).await;
    }
}

pub fn split(stream: TcpStream, lengths: Arc<LengthTable>) -> (PacketReader, PacketWriter) {
    let _ = stream.set_nodelay(true);
    let (read, write) = stream.into_split();
    let reader = PacketReader {
        stream: read,
        lengths,
        buf: BytesMut::with_capacity(1024),
        tokens: PACKET_BURST,
        refilled: Instant::now(),
    };
    (reader, PacketWriter(write))
}

/// The address a client should use for the next server.
pub fn advertised_ip(public: Option<Ipv4Addr>, peer: SocketAddr, local: SocketAddr) -> Ipv4Addr {
    let v4 = |ip: IpAddr| match ip.to_canonical() {
        IpAddr::V4(ip) => ip,
        IpAddr::V6(_) => Ipv4Addr::LOCALHOST,
    };
    let near = v4(peer.ip());
    match public {
        Some(public) if !near.is_loopback() && !near.is_private() => public,
        _ => v4(local.ip()),
    }
}

/// Slows down password guessing: too many failures from one address pause its logins.
#[derive(Default)]
pub struct LoginGuard(Mutex<HashMap<IpAddr, (u32, Instant)>>);

const MAX_FAILURES: u32 = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(300);

impl LoginGuard {
    pub fn allows(&self, ip: IpAddr) -> bool {
        let failures = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        !failures.get(&ip).is_some_and(|(n, since)| *n >= MAX_FAILURES && since.elapsed() < FAILURE_WINDOW)
    }

    pub fn failed(&self, ip: IpAddr) {
        let mut failures = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        failures.retain(|_, (_, since)| since.elapsed() < FAILURE_WINDOW);
        failures.entry(ip).or_insert((0, Instant::now())).0 += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_limits_hold_and_release() {
        let limits = Limits::new(3, 2);
        let (a, b) = (IpAddr::from([10, 0, 0, 1]), IpAddr::from([10, 0, 0, 2]));
        let first = limits.admit(a).unwrap();
        let _second = limits.admit(a).unwrap();
        assert!(limits.admit(a).is_none(), "per address");
        let _third = limits.admit(b).unwrap();
        assert!(limits.admit(b).is_none(), "in total");
        drop(first);
        assert!(limits.admit(b).is_some());
    }

    #[test]
    fn password_guessing_is_paused() {
        let guard = LoginGuard::default();
        let ip = IpAddr::from([10, 0, 0, 1]);
        (0..MAX_FAILURES).for_each(|_| {
            assert!(guard.allows(ip));
            guard.failed(ip);
        });
        assert!(!guard.allows(ip));
        assert!(guard.allows([10, 0, 0, 2].into()));
    }

    #[test]
    fn public_address_is_only_for_outside_players() {
        let public = Ipv4Addr::new(203, 0, 113, 5);
        let local = "192.168.1.10:6900".parse().unwrap();
        let ip = |peer: &str| advertised_ip(Some(public), peer.parse().unwrap(), local);
        assert_eq!(ip("198.51.100.7:1000"), public);
        assert_eq!(ip("192.168.1.20:1000"), Ipv4Addr::new(192, 168, 1, 10));
        assert_eq!(advertised_ip(None, "198.51.100.7:1".parse().unwrap(), local), Ipv4Addr::new(192, 168, 1, 10));
    }
}
