//! Load test: many players walk around while we measure how fast the server
//! answers. Works with Rusthena and rAthena, so both can be compared.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::Parser;
use rusthena_bot::{Player, id_of};
use rusthena_protocol::Pos;
use tokio::sync::{Barrier, Semaphore};
use tokio::task::JoinSet;

/// Accounts must exist as <prefix>0000, <prefix>0001, ... with one password.
#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:6900")]
    server: SocketAddr,
    #[arg(long, default_value = "bench")]
    prefix: String,
    #[arg(long, default_value = "benchpass")]
    password: String,
    #[arg(long, default_value_t = 100)]
    players: usize,
    /// Seconds to measure once everyone is in the world.
    #[arg(long, default_value_t = 20)]
    seconds: u64,
    /// Milliseconds between a player's walks.
    #[arg(long, default_value_t = 1000)]
    walk_every: u64,
}

#[derive(Default)]
struct Report {
    /// Time from a clock request to its answer: how long the map loop lags.
    answers: Vec<Duration>,
    packets: HashMap<u16, u64>,
    bytes: u64,
    lost: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Arc::new(Args::parse());
    let logins = Arc::new(Semaphore::new(16));
    let ready = Arc::new(Barrier::new(args.players + 1));
    let stop = Arc::new(AtomicBool::new(false));
    let mut players = JoinSet::new();
    let started = Instant::now();
    for i in 0..args.players {
        let (args, logins, ready, stop) = (args.clone(), logins.clone(), ready.clone(), stop.clone());
        players.spawn(async move {
            let user = format!("{}{i:04}", args.prefix);
            let permit = logins.acquire().await;
            let joined = Player::join(args.server, &user, &args.password, &user).await;
            drop(permit);
            if let Err(e) = &joined {
                eprintln!("{user}: {e:#}");
            }
            let Ok(player) = joined else {
                ready.wait().await;
                return Report { lost: true, ..Report::default() };
            };
            play(player, i as u64, &args, &ready, &stop).await
        });
    }
    ready.wait().await;
    println!("{} players ready after {:.1?}", args.players, started.elapsed());
    tokio::time::sleep(Duration::from_secs(args.seconds)).await;
    stop.store(true, Ordering::Relaxed);

    let reports = players.join_all().await;
    let mut answers: Vec<_> = reports.iter().flat_map(|r| &r.answers).copied().collect();
    answers.sort_unstable();
    let at = |share: f64| answers.get((answers.len() as f64 * share) as usize).copied().unwrap_or_default();
    let seconds = args.seconds as f64;
    println!(
        "answer time: median {:.2?}, 99% {:.2?}, worst {:.2?} ({} samples)",
        at(0.5),
        at(0.99),
        answers.last().copied().unwrap_or_default(),
        answers.len()
    );
    let mut by_id: HashMap<u16, u64> = HashMap::new();
    for (id, count) in reports.iter().flat_map(|r| &r.packets) {
        *by_id.entry(*id).or_default() += count;
    }
    println!(
        "received: {:.0} packets/s, {:.1} MB/s; lost players: {}",
        by_id.values().sum::<u64>() as f64 / seconds,
        reports.iter().map(|r| r.bytes).sum::<u64>() as f64 / seconds / 1e6,
        reports.iter().filter(|r| r.lost).count()
    );
    let mut top: Vec<_> = by_id.into_iter().collect();
    top.sort_unstable_by_key(|(_, count)| std::cmp::Reverse(*count));
    let top: Vec<_> = top.iter().take(6).map(|(id, n)| format!("{id:04x}: {:.0}/s", *n as f64 / seconds)).collect();
    println!("most frequent: {}", top.join(", "));
    Ok(())
}

async fn play(mut player: Player, seed: u64, args: &Args, ready: &Barrier, stop: &AtomicBool) -> Report {
    let mut report = Report::default();
    // Keep reading while the others log in. Waiting counts only once, even when
    // the connection ends meanwhile.
    let everyone = ready.wait();
    tokio::pin!(everyone);
    let ended = tokio::select! {
        _ = &mut everyone => None,
        ended = async {
            loop {
                match player.connection.next().await {
                    Ok(Some(_)) => {}
                    Ok(None) => break "closed by the server".to_owned(),
                    Err(e) => break format!("{e:#}"),
                }
            }
        } => Some(ended),
    };
    if let Some(reason) = ended {
        eprintln!("{} lost: {reason}", player.name);
        everyone.await;
        report.lost = true;
        return report;
    }
    let mut home = player.pos;
    let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut random = move |range: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % range
    };
    let every = Duration::from_millis(args.walk_every);
    // Spread out, so players do not all act in the same instant.
    let offset = Duration::from_millis(random(args.walk_every.max(1)));
    let start = tokio::time::Instant::now() + offset;
    let mut walk = tokio::time::interval_at(start, every);
    let mut clock = tokio::time::interval_at(start + every / 2, every);
    let mut asked = None;
    while !stop.load(Ordering::Relaxed) {
        let sent = tokio::select! {
            packet = player.connection.next() => {
                let packet = match packet {
                    Ok(Some(packet)) => packet,
                    other => {
                        eprintln!("{} lost: {:?}", player.name, other.map(drop));
                        report.lost = true;
                        break;
                    }
                };
                *report.packets.entry(id_of(&packet)).or_default() += 1;
                report.bytes += packet.len() as u64;
                // Walked into a warp: load the new map and carry on there.
                if id_of(&packet) == 0x0091 && player.apply_map_change(&packet).is_ok() {
                    home = player.pos;
                    if player.loaded().await.is_err() {
                        report.lost = true;
                        break;
                    }
                }
                if id_of(&packet) == 0x007f && let Some(since) = asked.take() {
                    report.answers.push(Instant::elapsed(&since));
                }
                Ok(())
            }
            _ = walk.tick() => {
                let near = |home: u16, r: u64| (i64::from(home) + r as i64 - 5).max(1) as u16;
                let to = Pos::new(near(home.x, random(11)), near(home.y, random(11)));
                player.walk(to).await
            }
            _ = clock.tick(), if asked.is_none() => {
                asked = Some(Instant::now());
                player.ask_time().await
            }
        };
        if sent.is_err() {
            report.lost = true;
            break;
        }
    }
    report
}
