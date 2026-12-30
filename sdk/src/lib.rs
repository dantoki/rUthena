//! Write plugins for Rusthena in Rust.
//!
//! ```ignore
//! rusthena_plugin::hooks! {
//!     command => on_command,
//!     before_drop => luckier,
//! }
//!
//! fn on_command(player: Player, _command: u32) {
//!     player.tell(&format!("You said: {}", text()));
//! }
//!
//! fn luckier(_player: Player, monster: u32, _item: u32, chance: u32) -> u32 {
//!     if monster == PORING { chance * 2 } else { chance }
//! }
//! ```
//!
//! Things to know:
//! - A plugin has one copy per map worker, and a copy starts afresh after an
//!   error. Keep anything that matters with [`save`] and [`load`].
//! - Players and monsters are found only on the map the call is about.
//! - A call may take about ten milliseconds and 64 MB of memory.

mod raw {
    #[link(wasm_import_module = "rusthena")]
    unsafe extern "C" {
        pub fn log(at: *const u8, len: usize);
        pub safe fn random(low: i32, high: i32) -> i32;
        pub fn text(at: *mut u8, room: usize) -> i32;
        pub fn set_text(at: *const u8, len: usize);
        pub safe fn arg_count() -> u32;
        pub safe fn arg_int(n: u32) -> i64;
        pub fn arg_text(n: u32, at: *mut u8, room: usize) -> i32;
        pub fn map_name(at: *mut u8, room: usize) -> i32;
        pub safe fn monster_kind(unit: u32) -> u32;
        pub fn store_get(player: u32, key: *const u8, len: usize, at: *mut u8, room: usize) -> i32;
        pub fn store_set(player: u32, key: *const u8, len: usize, at: *const u8, size: usize) -> i32;
        pub fn player_name(player: u32, at: *mut u8, room: usize) -> i32;
        pub safe fn player_get(player: u32, what: u32) -> i64;
        pub safe fn count_item(player: u32, item: u32) -> u32;
        pub fn tell(player: u32, at: *const u8, len: usize);
        pub safe fn player_set(player: u32, what: u32, value: i64) -> i32;
        pub safe fn heal(player: u32, hp: i32, sp: i32);
        pub safe fn give_item(player: u32, item: u32, amount: u32) -> i32;
        pub safe fn take_item(player: u32, item: u32, amount: u32) -> i32;
        pub fn warp(player: u32, at: *const u8, len: usize, x: u32, y: u32) -> i32;
        pub fn announce(at: *const u8, len: usize);
        pub safe fn drop_item(near: u32, item: u32, amount: u32) -> i32;
        pub safe fn spawn_monster(near: u32, kind: u32, count: u32) -> u32;
    }
}

/// The longest text that is passed in either direction.
const TEXT: usize = 4096;

fn fetch(fill: impl Fn(*mut u8, usize) -> i32) -> Option<String> {
    let mut buffer = vec![0; TEXT];
    let len = fill(buffer.as_mut_ptr(), buffer.len());
    buffer.truncate(usize::try_from(len).ok()?);
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

/// Texts are cut at the limit, between two characters.
fn short(text: &str) -> &str {
    let end = (0..=text.len().min(TEXT)).rev().find(|i| text.is_char_boundary(*i));
    &text[..end.unwrap_or(0)]
}

/// Writes to the server's log.
pub fn log(text: &str) {
    let text = short(text);
    unsafe { raw::log(text.as_ptr(), text.len()) }
}

/// A random number between both, including them.
pub fn random(low: i32, high: i32) -> i32 {
    raw::random(low, high)
}

/// What the call is about: the rest of a command, a chat line or a map.
pub fn text() -> String {
    fetch(|at, room| unsafe { raw::text(at, room) }).unwrap_or_default()
}

/// Changes a chat line, or gives a script command a text as its result.
pub fn set_text(text: &str) {
    let text = short(text);
    unsafe { raw::set_text(text.as_ptr(), text.len()) }
}

/// Arguments of a script command.
pub fn arg_count() -> u32 {
    raw::arg_count()
}

pub fn arg_int(n: u32) -> i64 {
    raw::arg_int(n)
}

pub fn arg_text(n: u32) -> String {
    fetch(|at, room| unsafe { raw::arg_text(n, at, room) }).unwrap_or_default()
}

/// The map the call is about; `-` in timers.
pub fn map_name() -> String {
    fetch(|at, room| unsafe { raw::map_name(at, room) }).unwrap_or_default()
}

/// The number of a monster in the monster table, or 0 if it is none.
pub fn monster_kind(unit: u32) -> u32 {
    raw::monster_kind(unit)
}

fn get(player: u32, key: &str) -> Option<String> {
    fetch(|at, room| unsafe { raw::store_get(player, key.as_ptr(), key.len(), at, room) })
}

fn set(player: u32, key: &str, value: &str) -> bool {
    value.len() <= TEXT
        && unsafe { raw::store_set(player, key.as_ptr(), key.len(), value.as_ptr(), value.len()) != 0 }
}

/// Something this plugin saved for the whole server. Keys are up to 32 of
/// a-z, 0-9 and `_`.
pub fn load(key: &str) -> Option<String> {
    get(0, key)
}

/// An empty value removes the key.
pub fn save(key: &str, value: &str) -> bool {
    set(0, key, value)
}

pub fn announce(text: &str) {
    let text = short(text);
    unsafe { raw::announce(text.as_ptr(), text.len()) }
}

/// Puts an item on the floor next to a player or monster.
pub fn drop_item(near: u32, item: u32, amount: u32) -> bool {
    raw::drop_item(near, item, amount) != 0
}

/// Returns how many appeared.
pub fn spawn_monster(near: u32, kind: u32, count: u32) -> u32 {
    raw::spawn_monster(near, kind, count)
}

/// Numbers about a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Stat {
    BaseExp = 1,
    JobExp = 2,
    Hp = 5,
    MaxHp = 6,
    Sp = 7,
    MaxSp = 8,
    StatusPoints = 9,
    BaseLevel = 11,
    SkillPoints = 12,
    Str = 13,
    Agi = 14,
    Vit = 15,
    Int = 16,
    Dex = 17,
    Luk = 18,
    Job = 19,
    Zeny = 20,
    JobLevel = 55,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Player(pub u32);

impl Player {
    pub fn name(self) -> String {
        fetch(|at, room| unsafe { raw::player_name(self.0, at, room) }).unwrap_or_default()
    }

    pub fn get(self, stat: Stat) -> i64 {
        raw::player_get(self.0, stat as u32)
    }

    pub fn set(self, stat: Stat, value: i64) -> bool {
        raw::player_set(self.0, stat as u32, value) != 0
    }

    /// Writes a line into the player's chat window.
    pub fn tell(self, text: &str) {
        let text = short(text);
        unsafe { raw::tell(self.0, text.as_ptr(), text.len()) }
    }

    pub fn heal(self, hp: i32, sp: i32) {
        raw::heal(self.0, hp, sp);
    }

    pub fn count_item(self, item: u32) -> u32 {
        raw::count_item(self.0, item)
    }

    /// All or nothing.
    pub fn give_item(self, item: u32, amount: u32) -> bool {
        raw::give_item(self.0, item, amount) != 0
    }

    /// All or nothing.
    pub fn take_item(self, item: u32, amount: u32) -> bool {
        raw::take_item(self.0, item, amount) != 0
    }

    /// 0, 0 is anywhere on the map.
    pub fn warp(self, map: &str, x: u32, y: u32) -> bool {
        unsafe { raw::warp(self.0, map.as_ptr(), map.len(), x, y) != 0 }
    }

    /// Something this plugin saved for this character.
    pub fn load(self, key: &str) -> Option<String> {
        get(self.0, key)
    }

    /// An empty value removes the key.
    pub fn save(self, key: &str, value: &str) -> bool {
        set(self.0, key, value)
    }
}

/// Whether something may go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Stop,
}

/// Connects functions of the plugin to hooks of the server.
#[macro_export]
macro_rules! hooks {
    ($($hook:ident => $function:path),* $(,)?) => { $(const _: () = { $crate::hook!($hook, $function); };)* };
}

#[doc(hidden)]
#[macro_export]
macro_rules! hook {
    (command, $f:path) => {
        #[unsafe(export_name = "command")]
        extern "C" fn __hook(player: u32, command: u32) {
            $f($crate::Player(player), command)
        }
    };
    // No player is given when a script runs without one.
    (script_command, $f:path) => {
        #[unsafe(export_name = "script_command")]
        extern "C" fn __hook(player: u32, command: u32) -> i64 {
            $f((player != 0).then_some($crate::Player(player)), command)
        }
    };
    (before_chat, $f:path) => {
        #[unsafe(export_name = "before_chat")]
        extern "C" fn __hook(player: u32) -> i32 {
            ($f($crate::Player(player)) == $crate::Verdict::Stop) as i32
        }
    };
    (before_map_change, $f:path) => {
        #[unsafe(export_name = "before_map_change")]
        extern "C" fn __hook(player: u32, x: u32, y: u32) -> i32 {
            ($f($crate::Player(player), x, y) == $crate::Verdict::Stop) as i32
        }
    };
    // Attacker and target may be players or monsters.
    (before_damage, $f:path) => {
        #[unsafe(export_name = "before_damage")]
        extern "C" fn __hook(attacker: u32, target: u32, damage: u32) -> u32 {
            $f(attacker, target, damage)
        }
    };
    (after_death, $f:path) => {
        #[unsafe(export_name = "after_death")]
        extern "C" fn __hook(who: u32, by: u32) {
            $f(who, by)
        }
    };
    // The chance is out of 10,000.
    (before_drop, $f:path) => {
        #[unsafe(export_name = "before_drop")]
        extern "C" fn __hook(player: u32, monster: u32, item: u32, chance: u32) -> u32 {
            $f($crate::Player(player), monster, item, chance)
        }
    };
    (before_item_use, $f:path) => {
        #[unsafe(export_name = "before_item_use")]
        extern "C" fn __hook(player: u32, item: u32) -> i32 {
            ($f($crate::Player(player), item) == $crate::Verdict::Stop) as i32
        }
    };
    (after_item_use, $f:path) => {
        #[unsafe(export_name = "after_item_use")]
        extern "C" fn __hook(player: u32, item: u32) {
            $f($crate::Player(player), item)
        }
    };
    (timer, $f:path) => {
        #[unsafe(export_name = "timer")]
        extern "C" fn __hook() {
            $f()
        }
    };
    (after_login, $f:path) => {
        #[unsafe(export_name = "after_login")]
        extern "C" fn __hook(player: u32) {
            $f($crate::Player(player))
        }
    };
    (after_logout, $f:path) => {
        #[unsafe(export_name = "after_logout")]
        extern "C" fn __hook(player: u32) {
            $f($crate::Player(player))
        }
    };
    (after_map_change, $f:path) => {
        #[unsafe(export_name = "after_map_change")]
        extern "C" fn __hook(player: u32) {
            $f($crate::Player(player))
        }
    };
}
