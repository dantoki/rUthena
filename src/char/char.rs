//! Character selection: the PIN, the list, creating and deleting.

use std::sync::Arc;

use anyhow::{Context, bail};
use rusthena_common::config::StartItem;
use rusthena_common::db::{Taken, novice};
use rusthena_common::net::{PacketReader, PacketWriter, advertised_ip};
use rusthena_common::sessions::Keys;
use rusthena_common::{FIRST_PACKET, IDLE, Peer, Shared, date, now, password};
use rusthena_map::{Person, Saved, Stack};
use rusthena_protocol::Pos;
use rusthena_protocol::client::{self, CharRequest, NewCharacter, Ticket, pin_digits};
use rusthena_protocol::server::{self, Character, CreateError, Pin, ban, delete, reserve};
use tracing::{debug, info};

/// Wrong PINs in a row before the account is kept out for a while.
const PIN_TRIES: u32 = 3;
const PIN_BAN: u64 = 15 * 60;

pub async fn character(shared: &Shared, mut rx: PacketReader, mut tx: PacketWriter, peer: Peer) -> anyhow::Result<()> {
    let Some(packet) = rx.next(FIRST_PACKET).await? else {
        return Ok(());
    };
    let CharRequest::Enter(Ticket { account_id, login_id1, login_id2 }) = client::character(&packet)? else {
        bail!("character server got a request before login");
    };
    let keys = Keys { id1: login_id1, id2: login_id2 };
    let Some(kick) = shared.sessions.enter_characters(account_id, keys) else {
        tx.send([server::char_refused()]).await?;
        bail!("invalid ticket for account {account_id}");
    };
    let result = tokio::select! {
        result = select_character(shared, account_id, &kick, &mut rx, &mut tx, &peer) => result,
        () = kick.notified() => {
            let _ = tx.send([server::notify_ban(ban::LOGGED_IN_ELSEWHERE)]).await;
            Ok(())
        }
    };
    shared.sessions.leave_characters(account_id, &kick);
    tx.close().await;
    result
}

async fn select_character(
    shared: &Shared,
    account_id: u32,
    connection: &Arc<tokio::sync::Notify>,
    rx: &mut PacketReader,
    tx: &mut PacketWriter,
    peer: &Peer,
) -> anyhow::Result<()> {
    let mut secrets = shared.db.secrets(account_id).await?;
    let mut passed = !shared.config.pin || shared.sessions.pin_passed(account_id);
    let ask = |known: bool| if known { Pin::Ask } else { Pin::New };
    let mut seed = u32::from(rand::random::<u16>());
    let state = if passed { Pin::Passed } else { ask(secrets.pin_hash.is_some()) };
    tx.send(server::char_enter(account_id, shared.config.character_slots, state, seed)).await?;
    while let Some(packet) = rx.next(IDLE).await? {
        let request = client::character(&packet)?;
        // The new state of the PIN code, and the digits to keep.
        let mut state = None;
        let mut new_pin = None;
        match &request {
            CharRequest::PinWindow if shared.config.pin => state = Some(ask(secrets.pin_hash.is_some())),
            CharRequest::PinNew(new) if shared.config.pin && secrets.pin_hash.is_none() => new_pin = Some(*new),
            CharRequest::PinEnter(tried) | CharRequest::PinChange { old: tried, .. }
                if shared.config.pin && secrets.pin_hash.is_some() =>
            {
                let digits = pin_digits(*tried, seed).context("a PIN has other signs than digits")?;
                let correct = password::verify(digits.into(), secrets.pin_hash.clone()).await?;
                let failures = shared.db.pin_tried(account_id, correct).await?;
                if !correct && failures.is_multiple_of(PIN_TRIES) {
                    shared.db.ban(account_id, Some(now() + PIN_BAN)).await?;
                    tx.send([server::pin(Pin::Wrong, account_id, seed)]).await?;
                    bail!("account {account_id} entered a wrong PIN {failures} times");
                }
                match &request {
                    _ if !correct => state = Some(Pin::Wrong),
                    CharRequest::PinChange { new, .. } => new_pin = Some(*new),
                    _ => state = Some(Pin::Passed),
                }
            }
            CharRequest::PinNew(_) | CharRequest::PinEnter(_) | CharRequest::PinChange { .. } => {
                bail!("a PIN nobody asked for")
            }
            _ => {}
        }
        if let Some(new) = new_pin {
            let digits = pin_digits(new, seed).context("a PIN has other signs than digits")?;
            state = Some(if simple(digits) { Pin::TooSimple } else { Pin::Passed });
            if !simple(digits) {
                let hash = tokio::task::spawn_blocking(move || password::hash(&digits)).await??;
                shared.db.set_pin(account_id, Some(&hash)).await?;
                secrets.pin_hash = Some(hash);
            }
        }
        if let Some(state) = state {
            if state == Pin::Passed {
                passed = true;
                shared.sessions.pass_pin(account_id, connection);
            }
            seed = rand::random::<u16>().into();
            tx.send([server::pin(state, account_id, seed)]).await?;
            continue;
        }
        if !passed && !matches!(request, CharRequest::List | CharRequest::Other(_)) {
            bail!("account {account_id} did not enter its PIN");
        }
        match request {
            CharRequest::List => {
                let characters = characters(shared, account_id).await?;
                tx.send(server::char_list(&characters)).await?;
                let mut banned = Vec::new();
                for character in &characters {
                    let until = shared.db.character_ban(character.id).await?;
                    if until > now() {
                        banned.push((character.id, format!("{}:{:02}", date(until), until % 60)));
                    }
                }
                if !banned.is_empty() {
                    tx.send([server::chars_banned(&banned)]).await?;
                }
            }
            CharRequest::Create(new) => {
                let answer = match create(shared, account_id, new).await? {
                    Ok(saved) => {
                        shared.world.created(Person::of(&saved.character));
                        server::char_created(&saved.character)
                    }
                    Err(reason) => server::char_create_refused(reason),
                };
                tx.send([answer]).await?;
            }
            CharRequest::Select { slot } => {
                let characters = characters(shared, account_id).await?;
                let chosen = characters.into_iter().find(|c| c.slot == slot && c.deletes_in == 0);
                let Some(chosen) = chosen else {
                    tx.send([server::char_refused()]).await?;
                    continue;
                };
                if shared.db.character_ban(chosen.id).await? > now() {
                    tx.send([server::char_refused()]).await?;
                    continue;
                }
                if !shared.sessions.select(account_id, connection, slot, chosen.id) {
                    bail!("account {account_id} was replaced by a newer login");
                }
                let ip = advertised_ip(shared.config.public_ip, peer.remote, peer.local);
                tx.send([server::map_server(chosen.id, &chosen.map, ip, shared.ports.map)]).await?;
                while rx.next(FIRST_PACKET).await?.is_some() {}
                return Ok(());
            }
            CharRequest::DeleteReserve { char_id } => {
                let (result, seconds) = reserve_deletion(shared, account_id, char_id).await?;
                tx.send([server::char_delete_reserved(char_id, result, seconds)]).await?;
            }
            CharRequest::DeleteCancel { char_id } => {
                let owned = characters(shared, account_id).await?.iter().any(|c| c.id == char_id);
                if owned {
                    shared.db.set_deletion(char_id, 0).await?;
                }
                tx.send([server::char_delete_cancelled(char_id, owned)]).await?;
            }
            CharRequest::Delete { char_id, birth_date } => {
                let result = if birth_date == secrets.birth_date.as_bytes() {
                    delete_character(shared, account_id, char_id).await?
                } else {
                    delete::WRONG_BIRTH_DATE
                };
                if result == delete::OK {
                    tx.send(server::char_list(&characters(shared, account_id).await?)).await?;
                }
                tx.send([server::char_deleted(char_id, result)]).await?;
            }
            CharRequest::Enter(_) => bail!("second login on one connection"),
            CharRequest::Other(id) => debug!("character server ignores packet {id:#06x}"),
            // Done above.
            CharRequest::PinWindow
            | CharRequest::PinEnter(_)
            | CharRequest::PinNew(_)
            | CharRequest::PinChange { .. } => {}
        }
    }
    Ok(())
}

/// All the same digits, or one after another in either direction.
fn simple(pin: [u8; 4]) -> bool {
    let steps = [1, 2, 3].map(|i| (pin[i] + 10 - pin[i - 1]) % 10);
    [0, 1, 9].iter().any(|step| steps.iter().all(|s| s == step))
}

async fn characters(shared: &Shared, account_id: u32) -> anyhow::Result<Vec<Character>> {
    let mut list = Vec::new();
    for saved in shared.db.characters(account_id).await? {
        let mut character = saved.character;
        let at = shared.db.deletion(character.id).await?;
        // At least one second, since zero means that nobody asked for it.
        character.deletes_in = if at == 0 { 0 } else { u32::try_from(at.saturating_sub(now())).unwrap_or(0).max(1) };
        list.push(character);
    }
    Ok(list)
}

/// Returns a `reserve` result and the seconds to wait.
async fn reserve_deletion(shared: &Shared, account_id: u32, char_id: u32) -> anyhow::Result<(u32, u32)> {
    let list = characters(shared, account_id).await?;
    let Some(character) = list.iter().find(|c| c.id == char_id) else {
        return Ok((reserve::UNKNOWN, 0));
    };
    if character.deletes_in > 0 {
        return Ok((reserve::ALREADY, 0));
    }
    if shared.db.is_member("guild", character.guild, char_id).await? {
        return Ok((reserve::IN_GUILD, 0));
    }
    if shared.db.is_member("party", character.party, char_id).await? {
        return Ok((reserve::IN_PARTY, 0));
    }
    let wait = shared.config.delete_delay_hours.saturating_mul(3600);
    shared.db.set_deletion(char_id, now() + u64::from(wait)).await?;
    Ok((reserve::OK, wait))
}

/// Returns a `delete` result.
async fn delete_character(shared: &Shared, account_id: u32, char_id: u32) -> anyhow::Result<u32> {
    let list = characters(shared, account_id).await?;
    let Some(character) = list.iter().find(|c| c.id == char_id) else {
        return Ok(delete::UNKNOWN);
    };
    let at = shared.db.deletion(char_id).await?;
    if at == 0 || at > now() {
        return Ok(delete::TOO_EARLY);
    }
    shared.db.delete_character(char_id).await?;
    shared.world.deleted(char_id);
    info!(target: "audit", "account {account_id} deleted {} ({char_id})", String::from_utf8_lossy(&character.name));
    Ok(delete::OK)
}

async fn create(shared: &Shared, account_id: u32, new: NewCharacter) -> anyhow::Result<Result<Saved, CreateError>> {
    const NOVICE: u32 = 0;
    const HAIR_STYLES: std::ops::RangeInclusive<u16> = 1..=42;
    const HAIR_COLORS: std::ops::RangeInclusive<u16> = 0..=8;

    if new.slot >= shared.config.character_slots {
        return Ok(Err(CreateError::BadSlot));
    }
    let valid = valid_name(&new.name)
        && new.job == NOVICE
        && new.sex <= 1
        && HAIR_STYLES.contains(&new.hair_style)
        && HAIR_COLORS.contains(&new.hair_color);
    if !valid {
        return Ok(Err(CreateError::Denied));
    }
    let start = &shared.config.start;
    let mut character = novice(account_id);
    character.name = new.name;
    character.slot = new.slot;
    character.male = new.sex == 1;
    character.hair_style = new.hair_style;
    character.hair_color = new.hair_color;
    character.map.clone_from(&start.map);
    character.zeny = start.zeny;
    let pos = Pos::new(start.x, start.y);
    let inventory = starting_items(shared);
    let mut saved = Saved { character, pos, home_map: start.map.clone(), home: pos, inventory, ..Saved::default() };
    Ok(match shared.db.create_character(&mut saved).await? {
        Ok(()) => Ok(saved),
        Err(Taken::Name) => Err(CreateError::NameTaken),
        Err(Taken::Slot) => Err(CreateError::Denied),
    })
}

fn starting_items(shared: &Shared) -> Vec<Option<Stack>> {
    let game = shared.world.game();
    let items = &game.data.items;
    let stack = |i: &StartItem| {
        let item = items.get(i.id)?;
        let worn = if i.worn { item.locations } else { 0 };
        Some(Stack { worn, ..Stack::new(i.id, i.amount) })
    };
    shared.config.start.items.iter().filter_map(stack).map(Some).collect()
}

/// 4 to 23 letters, digits and single inner spaces.
fn valid_name(name: &[u8]) -> bool {
    (4..=23).contains(&name.len())
        && name.iter().all(|b| b.is_ascii_alphanumeric() || *b == b' ')
        && !name.starts_with(b" ")
        && !name.ends_with(b" ")
        && !name.windows(2).any(|w| w == b"  ")
}

#[cfg(test)]
mod tests {
    use super::{simple, valid_name};

    #[test]
    fn pins() {
        for bad in [b"0000", b"1234", b"8901", b"4321", b"1098"] {
            assert!(simple(*bad), "{bad:?}");
        }
        for good in [b"2846", b"1233", b"1235"] {
            assert!(!simple(*good), "{good:?}");
        }
    }

    #[test]
    fn character_names() {
        for good in ["Rusthena", "Two Words", "abc1", "TwentyThreeCharactersAb"] {
            assert!(valid_name(good.as_bytes()), "{good}");
        }
        for bad in ["", "abc", " lead", "trail ", "two  spaces", "semi;colon", "new\nline", "TwentyFourCharactersAbcd"]
        {
            assert!(!valid_name(bad.as_bytes()), "{bad}");
        }
        assert!(!valid_name("Ünicode".as_bytes()));
    }
}
