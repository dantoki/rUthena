//! Tracks where each account is, from login to leaving the world.
//!
//! An account has at most one session, and each step may only follow the one
//! before it. That is what stops a character from being online twice.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusthena_map::Outbox;
use tokio::sync::Notify;

/// Time a client has to move on to the next server.
const HANDOFF: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keys {
    pub id1: u32,
    pub id2: u32,
}

impl Keys {
    fn random() -> Self {
        Self { id1: rand::random(), id2: rand::random() }
    }
}

enum Stage {
    /// Logged in, or back from the world; may enter character selection.
    ToCharacters {
        until: Instant,
    },
    AtCharacters {
        kick: Arc<Notify>,
    },
    /// Picked a character; may enter the world with it.
    ToWorld {
        slot: u8,
        char_id: u32,
        until: Instant,
    },
    /// In the world, or leaving it and still being saved.
    InWorld {
        char_id: u32,
        outbox: Outbox,
    },
}

struct Session {
    keys: Keys,
    /// What the client shows with requests over HTTP.
    token: String,
    /// The PIN was right, so it is not asked for again after leaving the world.
    pin: bool,
    stage: Stage,
}

/// Sixteen letters fit into the packet.
fn new_token() -> String {
    format!("{:016x}", rand::random::<u64>())
}

#[derive(Default)]
pub struct Sessions(Mutex<HashMap<u32, Session>>);

#[derive(Debug, PartialEq, Eq)]
pub struct StillOnline;

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Session>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces an older session, unless its character is still in the world.
    /// In that case the character is kicked, and the player can retry shortly.
    pub fn login(&self, account_id: u32) -> Result<Keys, StillOnline> {
        let mut sessions = self.lock();
        match sessions.get(&account_id).map(|s| &s.stage) {
            Some(Stage::InWorld { outbox, .. }) => {
                outbox.disconnect();
                return Err(StillOnline);
            }
            Some(Stage::AtCharacters { kick }) => kick.notify_one(),
            _ => {}
        }
        let keys = Keys::random();
        let stage = Stage::ToCharacters { until: Instant::now() + HANDOFF };
        sessions.insert(account_id, Session { keys, token: new_token(), pin: false, stage });
        Ok(keys)
    }

    /// Whether a request over HTTP is from this account. Without a token it
    /// only has to be logged in.
    pub fn may_ask(&self, account_id: u32, token: Option<&str>) -> bool {
        self.lock().get(&account_id).is_some_and(|s| token.is_none_or(|token| s.token == token))
    }

    pub fn token(&self, account_id: u32) -> String {
        self.lock().get(&account_id).map(|s| s.token.clone()).unwrap_or_default()
    }

    /// Returns a signal that ends the connection when the account logs in again.
    pub fn enter_characters(&self, account_id: u32, keys: Keys) -> Option<Arc<Notify>> {
        let mut sessions = self.lock();
        let session = sessions.get_mut(&account_id).filter(|s| s.keys == keys)?;
        match session.stage {
            Stage::ToCharacters { until } if until > Instant::now() => {}
            _ => return None,
        }
        let kick = Arc::new(Notify::new());
        session.stage = Stage::AtCharacters { kick: kick.clone() };
        Some(kick)
    }

    pub fn pin_passed(&self, account_id: u32) -> bool {
        self.lock().get(&account_id).is_some_and(|s| s.pin)
    }

    pub fn pass_pin(&self, account_id: u32, connection: &Arc<Notify>) {
        if let Some(session) = self.lock().get_mut(&account_id)
            && matches!(&session.stage, Stage::AtCharacters { kick } if Arc::ptr_eq(kick, connection))
        {
            session.pin = true;
        }
    }

    /// Ends whatever the account is doing. A character in the world is saved first.
    pub fn kick(&self, account_id: u32) {
        let mut sessions = self.lock();
        match sessions.get(&account_id).map(|s| &s.stage) {
            Some(Stage::InWorld { outbox, .. }) => outbox.disconnect(),
            Some(Stage::AtCharacters { kick }) => kick.notify_one(),
            Some(_) => drop(sessions.remove(&account_id)),
            None => {}
        }
    }

    /// Ends it if it is about this character. Someone who still chooses one
    /// starts over, with the list as it is now.
    pub fn kick_character(&self, account_id: u32, character: u32) {
        let other = match self.lock().get(&account_id).map(|s| &s.stage) {
            Some(Stage::InWorld { char_id, .. } | Stage::ToWorld { char_id, .. }) => *char_id != character,
            _ => false,
        };
        if !other {
            self.kick(account_id);
        }
    }

    pub fn is_in_world(&self, account_id: u32) -> bool {
        self.lock().get(&account_id).is_some_and(|s| matches!(s.stage, Stage::InWorld { .. }))
    }

    pub fn plays(&self, account_id: u32, character: u32) -> bool {
        let sessions = self.lock();
        let stage = sessions.get(&account_id).map(|s| &s.stage);
        matches!(stage, Some(Stage::InWorld { char_id, .. }) if *char_id == character)
    }

    pub fn select(&self, account_id: u32, connection: &Arc<Notify>, slot: u8, char_id: u32) -> bool {
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(&account_id) else {
            return false;
        };
        let ours = matches!(&session.stage, Stage::AtCharacters { kick } if Arc::ptr_eq(kick, connection));
        if ours {
            session.stage = Stage::ToWorld { slot, char_id, until: Instant::now() + HANDOFF };
        }
        ours
    }

    /// The character connection closed without picking a character.
    pub fn leave_characters(&self, account_id: u32, connection: &Arc<Notify>) {
        let mut sessions = self.lock();
        let ours = sessions
            .get(&account_id)
            .is_some_and(|s| matches!(&s.stage, Stage::AtCharacters { kick } if Arc::ptr_eq(kick, connection)));
        if ours {
            sessions.remove(&account_id);
        }
    }

    /// Returns the chosen slot. Works once per selection.
    pub fn enter_world(&self, account_id: u32, char_id: u32, id1: u32, outbox: &Outbox) -> Option<u8> {
        let mut sessions = self.lock();
        let session = sessions.get_mut(&account_id).filter(|s| s.keys.id1 == id1)?;
        let Stage::ToWorld { slot, char_id: chosen, until } = session.stage else {
            return None;
        };
        if chosen != char_id || until <= Instant::now() {
            return None;
        }
        session.stage = Stage::InWorld { char_id, outbox: outbox.clone() };
        Some(slot)
    }

    /// A player who trades without a client is back after a restart.
    pub fn resume(&self, account_id: u32, char_id: u32, outbox: &Outbox) -> bool {
        let mut sessions = self.lock();
        if sessions.contains_key(&account_id) {
            return false;
        }
        let stage = Stage::InWorld { char_id, outbox: outbox.clone() };
        sessions.insert(account_id, Session { keys: Keys::random(), token: new_token(), pin: false, stage });
        true
    }

    /// Call only after the character is saved.
    pub fn leave_world(&self, account_id: u32, to_characters: bool) {
        let mut sessions = self.lock();
        if to_characters {
            if let Some(session) = sessions.get_mut(&account_id) {
                session.stage = Stage::ToCharacters { until: Instant::now() + HANDOFF };
            }
        } else {
            sessions.remove(&account_id);
        }
    }

    pub fn in_world(&self) -> usize {
        self.lock().values().filter(|s| matches!(s.stage, Stage::InWorld { .. })).count()
    }

    /// Drops handoffs that were never completed.
    pub fn remove_expired(&self) {
        let now = Instant::now();
        self.lock().retain(|_, s| match s.stage {
            Stage::ToCharacters { until } | Stage::ToWorld { until, .. } => until > now,
            _ => true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_cannot_be_skipped_or_repeated() {
        let sessions = Sessions::default();
        let (outbox, _rx) = Outbox::new();
        let keys = sessions.login(1).unwrap();
        assert_eq!(sessions.enter_world(1, 5, keys.id1, &outbox), None);
        assert!(sessions.enter_characters(1, Keys { id1: !keys.id1, ..keys }).is_none());
        let connection = sessions.enter_characters(1, keys).unwrap();
        assert!(sessions.enter_characters(1, keys).is_none());

        assert!(sessions.select(1, &connection, 0, 5));
        assert_eq!(sessions.enter_world(1, 6, keys.id1, &outbox), None);
        assert_eq!(sessions.enter_world(1, 5, keys.id1, &outbox), Some(0));
        assert_eq!(sessions.enter_world(1, 5, keys.id1, &outbox), None);

        // Online until the world lets go.
        assert_eq!(sessions.login(1), Err(StillOnline));
        sessions.leave_world(1, false);
        assert!(sessions.login(1).is_ok());
    }

    #[test]
    fn a_replaced_character_connection_cannot_act() {
        let sessions = Sessions::default();
        let keys = sessions.login(1).unwrap();
        let old = sessions.enter_characters(1, keys).unwrap();
        let keys = sessions.login(1).unwrap();
        assert!(!sessions.select(1, &old, 0, 5));
        sessions.leave_characters(1, &old);
        assert!(sessions.enter_characters(1, keys).is_some());
    }
}
