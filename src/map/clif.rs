//! The world's side of a client connection.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusthena_protocol::Bytes;
use tokio::sync::Notify;

/// Whoever has this much waiting does not read any more. In the middle of a
/// thousand players this is what comes in within ten seconds.
const MOST: usize = 2 << 20;

/// How much room for packets stays with a client that has none waiting.
const KEEP: usize = 4 << 10;

/// Packets waiting for one client. Never blocks: a client that cannot keep up
/// is disconnected instead of slowing down its map.
///
/// In a crowd each step of each player goes to everyone else, so there are
/// millions of these per second. They are copied one after the other into the
/// same bytes, which the network then sends at once.
#[derive(Debug, Clone)]
pub struct Outbox(Arc<Sending>);

/// Ends the queue when the last outbox is gone.
#[derive(Debug)]
struct Sending {
    queue: Arc<Queue>,
    kill: Notify,
}

#[derive(Debug, Default)]
struct Queue {
    waiting: Mutex<Waiting>,
    filled: Notify,
}

#[derive(Debug, Default)]
struct Waiting {
    bytes: Vec<u8>,
    /// Where each packet ends.
    ends: Vec<u32>,
    /// The other side sleeps until there is something.
    asleep: bool,
    /// Nobody will add anything any more.
    ended: bool,
    /// Nobody will read it any more.
    unread: bool,
}

/// What an [`Outbox`] was given, in the same order.
#[derive(Debug)]
pub struct Packets(Arc<Queue>);

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Outbox {
    pub fn new() -> (Self, Packets) {
        let queue = Arc::<Queue>::default();
        (Self(Arc::new(Sending { queue: queue.clone(), kill: Notify::new() })), Packets(queue))
    }

    pub fn send(&self, packet: &[u8]) {
        let mut waiting = self.0.queue.lock();
        if waiting.unread || waiting.ended {
            return;
        }
        if waiting.bytes.len() + packet.len() > MOST {
            drop(waiting);
            return self.disconnect();
        }
        waiting.bytes.extend_from_slice(packet);
        let end = waiting.bytes.len() as u32;
        waiting.ends.push(end);
        let asleep = std::mem::take(&mut waiting.asleep);
        drop(waiting);
        if asleep {
            self.0.queue.filled.notify_one();
        }
    }

    /// What waits is still sent, but nothing after it.
    pub fn end(&self) {
        self.0.queue.lock().ended = true;
        self.0.queue.filled.notify_one();
    }

    /// Asks the network task to drop the connection.
    pub fn disconnect(&self) {
        self.0.kill.notify_one();
    }

    pub async fn disconnected(&self) {
        self.0.kill.notified().await;
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.queue.lock().ended = true;
        self.queue.filled.notify_one();
    }
}

impl Packets {
    /// Waits for packets and puts all there are into `bytes`, instead of what
    /// was in there. False once nothing can come any more.
    pub async fn take(&mut self, bytes: &mut Vec<u8>) -> bool {
        bytes.clear();
        // After arriving in a crowd each player would keep a large one.
        bytes.shrink_to(KEEP);
        loop {
            {
                let mut waiting = self.0.lock();
                if !waiting.bytes.is_empty() {
                    std::mem::swap(&mut waiting.bytes, bytes);
                    waiting.ends.clear();
                    return true;
                }
                if waiting.ended {
                    return false;
                }
                waiting.asleep = true;
            }
            self.0.filled.notified().await;
        }
    }

    /// The next packet, if there is one.
    pub fn pop(&mut self) -> Option<Bytes> {
        let mut waiting = self.0.lock();
        if waiting.ends.is_empty() {
            return None;
        }
        let end = waiting.ends.remove(0);
        waiting.ends.iter_mut().for_each(|e| *e -= end);
        Some(waiting.bytes.drain(..end as usize).collect())
    }

    /// Whether the last outbox is gone.
    pub fn is_ended(&self) -> bool {
        self.0.lock().ended
    }
}

impl Drop for Packets {
    fn drop(&mut self) {
        let mut waiting = self.0.lock();
        waiting.unread = true;
        (waiting.bytes, waiting.ends) = Default::default();
    }
}

/// Identifies a connection and tracks which worker owns its player.
///
/// When a player changes maps, the new worker first claims the route and then
/// looks at `closed`; the network first sets `closed` and then reads the route.
/// Whatever the timing, one side sees the other, so no player is left behind.
#[derive(Debug, Clone)]
pub struct ClientLink {
    pub connection: u64,
    pub outbox: Outbox,
    route: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    stays: Arc<AtomicBool>,
    address: Option<std::net::IpAddr>,
}

impl ClientLink {
    pub fn new(connection: u64, outbox: Outbox) -> Self {
        Self { connection, outbox, route: Arc::default(), closed: Arc::default(), stays: Arc::default(), address: None }
    }

    /// Notes where the client is.
    pub fn at(self, address: std::net::IpAddr) -> Self {
        Self { address: Some(address), ..self }
    }

    pub fn address(&self) -> Option<std::net::IpAddr> {
        self.address
    }

    pub fn route(&self) -> usize {
        self.route.load(Ordering::SeqCst)
    }

    pub fn claim(&self, worker: usize) {
        self.route.store(worker, Ordering::SeqCst);
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// The player stays in the world without a client. That ends when the
    /// outbox is told to disconnect.
    pub fn stay(&self) {
        self.stays.store(true, Ordering::SeqCst);
        self.outbox.end();
    }

    pub fn stays(&self) -> bool {
        self.stays.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::Outbox;

    #[tokio::test]
    async fn everything_sent_arrives_in_order_and_then_it_ends() {
        let (outbox, mut packets) = Outbox::new();
        let sender = std::thread::spawn(move || {
            for number in 0..200_000_u32 {
                outbox.send(&number.to_le_bytes());
            }
        });
        let (mut all, mut bytes) = (Vec::new(), Vec::new());
        while packets.take(&mut bytes).await {
            all.extend_from_slice(&bytes);
        }
        sender.join().unwrap();
        let numbers = all.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()));
        assert!(numbers.eq(0..200_000));
        assert!(packets.is_ended());
    }

    #[test]
    fn packets_stay_apart() {
        let (outbox, mut packets) = Outbox::new();
        outbox.send(b"one");
        outbox.send(b"second");
        assert_eq!(packets.pop().as_deref(), Some(&b"one"[..]));
        outbox.send(b"3");
        assert_eq!(packets.pop().as_deref(), Some(&b"second"[..]));
        assert_eq!(packets.pop().as_deref(), Some(&b"3"[..]));
        assert_eq!(packets.pop(), None);
    }
}
