//! What game masters and scripts change about accounts, by the name of a
//! character that may be offline.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use rusthena_common::sessions::Sessions;
use rusthena_common::{date, db::Db, now};
use rusthena_map::{AccountOrder, Changes, Person, WorldHandle};
use tokio::sync::Notify;
use tracing::{error, info, warn};

/// Answers of rAthena's `chrif_ack_login_req`.
const DONE: i64 = 0;
const NOT_FOUND: i64 = 1;
const NOT_ALLOWED: i64 = 2;
/// Numbers below are never one of an account.
const FIRST_ACCOUNT: u32 = 2_000_000;
/// `@accinfo` lists that many characters.
const MOST_FOUND: u32 = 10;

/// Classes only men have. The one for women is the next number.
const MALE_JOBS: [u16; 10] = [19, 4020, 4042, 4068, 4075, 4104, 4211, 4223, 4263, 4304];

/// The class of someone who becomes a man or a woman.
fn job_for(job: u16, male: bool) -> u16 {
    if male && job > 0 && MALE_JOBS.contains(&(job - 1)) {
        job - 1
    } else if !male && MALE_JOBS.contains(&job) {
        job + 1
    } else {
        job
    }
}

/// Whose sex changes once the player is gone and saved.
#[derive(Clone, Copy)]
enum SexChange {
    Account,
    Character(u32),
}

pub struct Desk {
    pub world: WorldHandle,
    /// Ends the server.
    pub ending: Arc<Notify>,
    waiting: Mutex<HashMap<u32, SexChange>>,
}

impl Desk {
    pub fn new(world: WorldHandle, ending: Arc<Notify>) -> Self {
        Self { world, ending, waiting: Mutex::default() }
    }

    pub async fn handle(&self, db: &Db, sessions: &Sessions, order: &AccountOrder) {
        let name = String::from_utf8_lossy(&order.name);
        let result = match order.what.as_str() {
            "accinfo" => self.show(db, sessions, order.by, &name).await,
            "email" => self.change_email(db, order, &name).await,
            "changesex" | "changecharsex" => self.change_sex(db, sessions, order, &name).await,
            "charban" | "charunban" => self.ban_character(db, sessions, order, &name).await,
            _ => self.ban(db, sessions, order, &name).await,
        };
        if let Err(e) = result {
            error!("{} of {name} failed: {e:#}", order.what);
            self.line(order.by, "An error occurred, bother your admin about it.");
        }
    }

    /// A line in the chat of who asked.
    fn line(&self, to: u32, text: &str) {
        self.world.tell("host_account_line", [to.into(), 0, 0, 0], text);
    }

    fn note(&self, order: &AccountOrder, name: &str, answer: i64) {
        info!(target: "audit", "account {} asks for {} of {name}: answer {answer}", order.by, order.what);
    }

    async fn ban(&self, db: &Db, sessions: &Sessions, order: &AccountOrder, name: &str) -> anyhow::Result<()> {
        // Numbers of `enum chrif_req_op`.
        let kind = match order.what.as_str() {
            "block" => 1,
            "ban" => 2,
            "unblock" => 3,
            "unban" => 4,
            what => {
                warn!("nobody knows how to do {what} for {name}");
                return Ok(());
            }
        };
        let answer = self.change(db, sessions, order, name).await?;
        self.note(order, name, answer);
        self.world.tell("host_account_answer", [order.by.into(), kind, answer, 0], name);
        Ok(())
    }

    async fn change(&self, db: &Db, sessions: &Sessions, order: &AccountOrder, name: &str) -> anyhow::Result<i64> {
        let Some(owner) = db.owner(name).await? else { return Ok(NOT_FOUND) };
        if order.by != 0 && owner.group > order.group {
            return Ok(NOT_ALLOWED);
        }
        let account = &owner.account;
        // One does not undo the other.
        let until = |until: u64| if account.blocked { None } else { Some(until) };
        match order.what.as_str() {
            "block" => db.ban(account.id, None).await?,
            "unblock" => db.ban(account.id, Some(account.banned_until)).await?,
            "unban" => db.ban(account.id, until(0)).await?,
            _ => {
                let start = account.banned_until.max(now());
                let end = start.saturating_add_signed(order.number);
                db.ban(account.id, until(if end > now() { end } else { 0 })).await?;
                if end <= now() {
                    return Ok(DONE);
                }
            }
        }
        if matches!(order.what.as_str(), "block" | "ban") {
            sessions.kick(account.id);
        }
        Ok(DONE)
    }
    /// Keeps one character out. Seconds below zero make it shorter.
    async fn ban_character(
        &self,
        db: &Db,
        sessions: &Sessions,
        order: &AccountOrder,
        name: &str,
    ) -> anyhow::Result<()> {
        // The original has no numbers for these; its answers go by the account's.
        let kind = if order.what == "charban" { 2 } else { 4 };
        let answer = match db.owner(name).await? {
            None => NOT_FOUND,
            Some(owner) if order.by != 0 && owner.group > order.group => NOT_ALLOWED,
            Some(owner) if order.what == "charban" => {
                let start = db.character_ban(owner.character).await?.max(now());
                let end = start.saturating_add_signed(order.number);
                let end = if end > now() { end } else { 0 };
                db.ban_character(owner.character, end).await?;
                if end > 0 {
                    sessions.kick_character(owner.account.id, owner.character);
                }
                DONE
            }
            Some(owner) => {
                db.ban_character(owner.character, 0).await?;
                DONE
            }
        };
        self.note(order, name, answer);
        if answer != DONE {
            self.world.tell("host_account_answer", [order.by.into(), kind, answer, 0], name);
        }
        Ok(())
    }

    async fn change_email(&self, db: &Db, order: &AccountOrder, old: &str) -> anyhow::Result<()> {
        let new = String::from_utf8_lossy(&order.text);
        const LONGEST: usize = 39;
        // As the original, it does not tell the player: that would help to guess.
        let changed = new.len() <= LONGEST && db.change_email(order.by, old, &new).await?;
        info!(target: "audit", "account {} changes its email address: {changed}", order.by);
        Ok(())
    }

    async fn change_sex(&self, db: &Db, sessions: &Sessions, order: &AccountOrder, name: &str) -> anyhow::Result<()> {
        let Some(owner) = db.owner(name).await? else { return Ok(()) };
        let account = owner.account.id;
        let change = if order.what == "changesex" { SexChange::Account } else { SexChange::Character(owner.character) };
        self.note(order, name, DONE);
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner).insert(account, change);
        // Whoever still chooses a character starts over, or they could enter
        // the world with what was read before.
        let playing = sessions.is_in_world(account);
        sessions.kick(account);
        // Otherwise `left` does it, once the character is saved.
        if !playing {
            self.left(db, account).await;
        }
        Ok(())
    }

    /// A player left and is saved, but cannot come back yet.
    pub async fn left(&self, db: &Db, account: u32) {
        let change = self.waiting.lock().unwrap_or_else(PoisonError::into_inner).remove(&account);
        let Some(change) = change else { return };
        if let Err(e) = self.apply(db, account, change).await {
            error!("changing the sex of account {account} failed: {e:#}");
        }
    }

    async fn apply(&self, db: &Db, account: u32, change: SexChange) -> anyhow::Result<()> {
        let list = db.characters(account).await?;
        let own = |id: u32| list.iter().find(|s| s.character.id == id);
        let (male, slots): (bool, Vec<u8>) = match change {
            SexChange::Character(id) => {
                let Some(one) = own(id) else { return Ok(()) };
                (!one.character.male, vec![one.character.slot])
            }
            SexChange::Account => {
                let male = !db.is_male(account).await?;
                db.set_male(account, male).await?;
                let others = list.iter().filter(|s| s.character.male != male);
                (male, others.map(|s| s.character.slot).collect())
            }
        };
        let mut changes = Changes::default();
        for slot in slots {
            let Some(mut saved) = db.load(account, slot).await? else { continue };
            let c = &mut saved.character;
            (c.male, c.job) = (male, job_for(c.job, male));
            (c.weapon, c.shield, c.head_top, c.head_mid, c.head_low) = (0, 0, 0, 0, 0);
            for item in saved.inventory.iter_mut().flatten() {
                item.worn = 0;
            }
            self.world.created(Person::of(&saved.character));
            changes.players.push(saved);
        }
        db.save(&changes, &HashMap::new()).await
    }

    /// `@accinfo` with the number of an account or the name of a character,
    /// where `%` stands for any letters.
    async fn show(&self, db: &Db, sessions: &Sessions, to: u32, query: &str) -> anyhow::Result<()> {
        let online = |id: u32, account: u32| if sessions.plays(account, id) { "Online" } else { "Offline" };
        let account = match query.parse::<u32>() {
            Ok(number) if number >= FIRST_ACCOUNT => number,
            _ => {
                let found = db.characters_like(query, MOST_FOUND).await?;
                match &found[..] {
                    [] => {
                        self.line(to, &format!("No matches were found for your criteria, '{query}'"));
                        return Ok(());
                    }
                    [one] => one.account_id,
                    _ => {
                        let count = found.len();
                        let text =
                            format!("Your query returned the following {count} results, please be more specific...");
                        self.line(to, &text);
                        for c in found {
                            let (name, aid) = (String::from_utf8_lossy(&c.name), c.account_id);
                            let state = online(c.id, aid);
                            let text =
                                format!("[AID: {aid}] {name} | \n | Level: {}/{} | {state}", c.base_level, c.job_level);
                            self.world.tell("host_account_line", [to.into(), c.job.into(), 0, 0], &text);
                        }
                        return Ok(());
                    }
                }
            }
        };
        let Some(info) = db.account_info(account).await? else {
            self.line(to, &format!("No account with ID '{account}' was found."));
            return Ok(());
        };
        info!(target: "audit", "account {to} looks at account {account}");
        // What the original calls a blocked account.
        let state = if info.blocked { 5 } else { 0 };
        let last = if info.last_login == 0 { "never".to_owned() } else { date(info.last_login) };
        self.line(to, &format!("-- Account {account} --"));
        self.line(to, &format!("User: {} | GM Group: {} | State: {state}", info.name, info.group));
        self.line(to, &format!("Account e-mail: {} | Birthdate: {}", info.email, info.birth_date));
        self.line(to, &format!("Last IP: {}", info.last_ip));
        self.line(to, &format!("This user has logged in {} times, the last time was at {last}", info.logins));
        self.line(to, "-- Character Details --");
        let characters = db.characters(account).await?;
        if characters.is_empty() {
            self.line(to, "This account doesn't have characters.");
        }
        for c in characters.iter().map(|s| &s.character) {
            let (name, state) = (String::from_utf8_lossy(&c.name), online(c.id, account));
            let text = format!(
                "[Slot/CID: {}/{}] {name} | \n | Level: {}/{} | {state}",
                c.slot, c.id, c.base_level, c.job_level
            );
            self.world.tell("host_account_line", [to.into(), c.job.into(), 0, 0], &text);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_for_men_and_women() {
        for (bard, dancer) in MALE_JOBS.map(|job| (job, job + 1)) {
            assert_eq!((job_for(bard, false), job_for(dancer, true)), (dancer, bard));
            assert_eq!((job_for(bard, true), job_for(dancer, false)), (bard, dancer));
        }
        assert_eq!((job_for(0, true), job_for(7, false)), (0, 7));
    }
}
