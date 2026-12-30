//! Login: checks name and password and sends the client on to character
//! selection.

use rusthena_common::net::{PacketReader, PacketWriter, advertised_ip};
use rusthena_common::{FIRST_PACKET, Peer, Shared, date, now, password};
use rusthena_protocol::Bytes;
use rusthena_protocol::client::{self, LoginRequest};
use rusthena_protocol::server::{self, WorldEntry, ban, refuse};
use tracing::info;

pub async fn login(shared: &Shared, mut rx: PacketReader, mut tx: PacketWriter, peer: Peer) -> anyhow::Result<()> {
    loop {
        let Some(packet) = rx.next(FIRST_PACKET).await? else {
            return Ok(());
        };
        let LoginRequest::Credentials { user, password } = client::login(&packet)? else {
            continue;
        };
        let answer = check_login(shared, &user, password, &peer).await?;
        tx.send([answer]).await?;
        // The client closes the connection once it has the answer.
        while rx.next(FIRST_PACKET).await?.is_some() {}
        return Ok(());
    }
}

async fn check_login(shared: &Shared, user: &[u8], password: Vec<u8>, peer: &Peer) -> anyhow::Result<Bytes> {
    let ip = peer.remote.ip();
    if !shared.login_guard.allows(ip) {
        return Ok(server::login_refused(refuse::REJECTED));
    }
    let account = match std::str::from_utf8(user) {
        Ok(user) => shared.db.account(user).await?,
        Err(_) => None,
    };
    let correct = password::verify(password.clone(), account.as_ref().map(|a| a.password_hash.clone())).await?;
    let Some(account) = account.filter(|_| correct) else {
        shared.login_guard.failed(ip);
        info!("failed login for {:?} from {ip}", String::from_utf8_lossy(user));
        return Ok(server::login_refused(refuse::WRONG_PASSWORD));
    };
    if account.blocked {
        return Ok(server::login_refused(refuse::BLOCKED));
    }
    if account.banned_until > now() {
        return Ok(server::login_banned(refuse::BANNED_UNTIL, &date(account.banned_until)));
    }
    let Ok(keys) = shared.sessions.login(account.id) else {
        return Ok(server::notify_ban(ban::STILL_ONLINE));
    };
    if password::is_outdated(&account.password_hash) {
        let hash = password::hash_later(password).await?;
        shared.db.renew_password(account.id, &account.password_hash, &hash).await?;
    }
    shared.db.logged_in(account.id, &ip.to_string()).await?;
    info!("account {} logged in from {ip}", account.id);
    let world = WorldEntry {
        ip: advertised_ip(shared.config.public_ip, peer.remote, peer.local),
        port: shared.ports.character,
        name: &shared.config.name,
        players: u16::try_from(shared.sessions.in_world()).unwrap_or(u16::MAX),
    };
    let token = shared.sessions.token(account.id);
    Ok(server::login_accepted(account.id, (keys.id1, keys.id2), account.male, &token, &world))
}
