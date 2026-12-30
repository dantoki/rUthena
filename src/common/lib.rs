//! What login, character selection and the map share: config, database,
//! connections and who is logged in.

pub mod config;
pub mod db;
pub mod net;
pub mod password;
pub mod sessions;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusthena_map::WorldHandle;

use config::Config;
use db::Db;
use net::LoginGuard;
use sessions::Sessions;

/// Time for a new connection to identify itself.
pub const FIRST_PACKET: Duration = Duration::from_secs(15);
/// The client reports in about every 12 seconds.
pub const IDLE: Duration = Duration::from_secs(90);

/// The ports in use, which differ from the config when that says 0.
#[derive(Debug, Clone, Copy)]
pub struct Ports {
    pub login: u16,
    pub character: u16,
    pub map: u16,
    pub web: u16,
    pub metrics: Option<u16>,
}

pub struct Shared {
    pub config: Config,
    pub ports: Ports,
    pub db: Arc<Db>,
    pub sessions: Arc<Sessions>,
    pub login_guard: LoginGuard,
    pub world: WorldHandle,
}

pub struct Peer {
    pub remote: SocketAddr,
    pub local: SocketAddr,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// UTC, as `2026-01-31 23:59`.
pub fn date(time: u64) -> String {
    // Days to a date, by Howard Hinnant's `civil_from_days`.
    let days = time / 86_400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (day, month) = (day - (153 * month + 2) / 5 + 1, if month < 10 { month + 3 } else { month - 9 });
    let year = year + era * 400 + u64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {:02}:{:02}", time / 3600 % 24, time / 60 % 60)
}

#[cfg(test)]
mod tests {
    use super::date;

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01 00:00");
        assert_eq!(date(951_782_399), "2000-02-28 23:59");
        assert_eq!(date(951_782_400), "2000-02-29 00:00");
        assert_eq!(date(1_798_761_599), "2026-12-31 23:59");
    }
}
