//! The connection of a player who is in the world: packets go in and out here.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use rusthena_common::net::{PacketReader, PacketWriter};
use rusthena_common::{FIRST_PACKET, IDLE, Peer, Shared};
use rusthena_map::{ClientLink, Outbox, Packets, WorldHandle};
use rusthena_protocol::Pos;
use rusthena_protocol::client::{self, MapRequest};
use rusthena_protocol::server::{self, ban};
use tracing::{info, warn};

static CONNECTIONS: AtomicU64 = AtomicU64::new(1);

pub async fn map(shared: &Shared, mut rx: PacketReader, mut tx: PacketWriter, peer: Peer) -> anyhow::Result<()> {
    let Some(packet) = rx.next(FIRST_PACKET).await? else {
        return Ok(());
    };
    let MapRequest::Enter(ticket) = client::map(&packet)? else {
        bail!("map server got a request before login");
    };
    let account_id = ticket.account_id;
    let (outbox, packets) = Outbox::new();
    let slot = shared.sessions.enter_world(account_id, ticket.char_id, ticket.login_id1, &outbox);
    let Some(slot) = slot else {
        tx.send([server::notify_ban(ban::SERVER_CLOSED)]).await?;
        bail!("invalid ticket for account {account_id}");
    };
    let link = ClientLink::new(CONNECTIONS.fetch_add(1, Ordering::Relaxed), outbox.clone()).at(peer.remote.ip());
    if let Err(error) = enter_world(shared, account_id, slot, &link).await {
        shared.sessions.leave_world(account_id, false);
        tx.send([server::notify_ban(ban::SERVER_CLOSED)]).await?;
        return Err(error);
    }

    // From here the world owns the player; `disconnect` makes it let go.
    let mut writer = tokio::spawn(write_packets(tx, packets));
    let result = tokio::select! {
        result = read_packets(shared, account_id, &link, &mut rx) => result,
        () = outbox.disconnected() => Ok(()),
        _ = &mut writer => Ok(()),
    };
    if link.stays() {
        tokio::spawn(stay(shared.world.clone(), account_id, link));
    } else {
        shared.world.disconnect(account_id, &link);
        drop(link);
    }
    // The writer ends with the last outbox.
    drop(outbox);
    if !writer.is_finished() {
        let _ = writer.await;
    }
    result
}

/// Waits until a player who sells without a client has to go: the account logs
/// in again, everything is sold, or the server ends.
async fn stay(world: WorldHandle, account_id: u32, link: ClientLink) {
    link.outbox.disconnected().await;
    world.disconnect(account_id, &link);
}

/// Brings back those who sold without a client before the server ended.
pub async fn resume_autotraders(shared: &Shared, traders: Vec<(u32, u32)>) {
    for (account_id, character) in traders {
        let (outbox, _) = Outbox::new();
        let link = ClientLink::new(CONNECTIONS.fetch_add(1, Ordering::Relaxed), outbox.clone());
        link.stay();
        let characters = shared.db.characters(account_id).await.unwrap_or_default();
        let slot = characters.iter().find(|s| s.character.id == character).map(|s| s.character.slot);
        let Some(slot) = slot.filter(|_| shared.sessions.resume(account_id, character, &outbox)) else { continue };
        if let Err(e) = enter_world(shared, account_id, slot, &link).await {
            warn!("character {character} cannot sell on: {e:#}");
            shared.sessions.leave_world(account_id, false);
            continue;
        }
        shared.world.request(account_id, &link, MapRequest::Loaded);
        tokio::spawn(stay(shared.world.clone(), account_id, link));
    }
}

async fn enter_world(shared: &Shared, account_id: u32, slot: u8, link: &ClientLink) -> anyhow::Result<()> {
    let mut saved = shared.db.load(account_id, slot).await?.context("character is gone")?;
    // Somebody may have been banned since the login, or while they sold.
    if shared.db.is_banned(account_id, saved.character.id).await? {
        bail!("character {} is banned", saved.character.id);
    }
    let start = &shared.config.start;
    let start_pos = Pos::new(start.x, start.y);
    if !shared.world.has_map(&saved.home_map) {
        saved.home_map.clone_from(&start.map);
        saved.home = start_pos;
    }
    // The map is not there any more, like that of an instance which ended.
    if !shared.world.has_map(&saved.character.map) && !shared.world.may_return(&saved) {
        saved.character.map.clone_from(&saved.home_map);
        saved.pos = saved.home;
    }
    // Left while dead: they wake up where they would have returned to.
    if saved.character.hp == 0 {
        saved.character.hp = 1;
        saved.character.map.clone_from(&saved.home_map);
        saved.pos = saved.home;
    }
    info!("{} enters {}", String::from_utf8_lossy(&saved.character.name), saved.character.map);
    shared.world.enter(saved, link.clone())
}

/// How fast requests of one player are taken. Clients send a few per second;
/// whoever floods the server waits, and costs the others on the map no time.
struct Pace {
    left: u32,
    since: Instant,
}

impl Pace {
    const BURST: u32 = 300;
    /// Time for one more request.
    const EACH: Duration = Duration::from_millis(10);

    fn new(now: Instant) -> Self {
        Self { left: Self::BURST, since: now }
    }

    /// How long this request has to wait, if at all.
    fn next(&mut self, now: Instant) -> Option<Duration> {
        let gained = now.duration_since(self.since).as_millis() / Self::EACH.as_millis();
        if gained > 0 {
            self.left = Self::BURST.min(self.left.saturating_add(u32::try_from(gained).unwrap_or(u32::MAX)));
            self.since = now;
        }
        if self.left == 0 {
            return Some(Self::EACH);
        }
        self.left -= 1;
        None
    }
}

async fn read_packets(
    shared: &Shared,
    account_id: u32,
    link: &ClientLink,
    rx: &mut PacketReader,
) -> anyhow::Result<()> {
    let mut pace = Pace::new(Instant::now());
    while let Some(packet) = rx.next(IDLE).await? {
        if let Some(wait) = pace.next(Instant::now()) {
            tokio::time::sleep(wait).await;
        }
        let request = client::map(&packet)?;
        shared.world.request(account_id, link, request);
    }
    Ok(())
}

/// Players in a crowd receive hundreds of packets per second. Packets that
/// follow each other within this time then share one write, which saves most of
/// the cost of sending. Everyone else gets each packet at once.
const GROUP_WRITES: Duration = Duration::from_millis(10);
/// A connection is busy after this many writes in one period.
const BUSY_WRITES: u32 = 8;
const BUSY_PERIOD: Duration = Duration::from_millis(100);

async fn write_packets(mut tx: PacketWriter, mut packets: Packets) {
    let mut bytes = Vec::new();
    let (mut busy, mut writes, mut period) = (false, 0, Instant::now());
    while packets.take(&mut bytes).await {
        if tx.write(&bytes).await.is_err() {
            break;
        }
        writes += 1;
        if period.elapsed() >= BUSY_PERIOD {
            busy = writes >= BUSY_WRITES;
            (writes, period) = (0, Instant::now());
        }
        if busy {
            tokio::time::sleep(GROUP_WRITES).await;
        }
    }
    tx.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_flood_has_to_wait() {
        let start = Instant::now();
        let mut pace = Pace::new(start);
        assert!((0..Pace::BURST).all(|_| pace.next(start).is_none()));
        assert_eq!(pace.next(start), Some(Pace::EACH));
        let later = start + Pace::EACH;
        assert_eq!((pace.next(later), pace.next(later)), (None, Some(Pace::EACH)));
        // Twenty requests each second go on for ever.
        let mut pace = Pace::new(start);
        assert!((0..10_000).all(|n| pace.next(start + n * Duration::from_millis(50)).is_none()));
    }
}
