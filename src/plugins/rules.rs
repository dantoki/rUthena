//! Everything a plugin can hook into or call. Adding to these lists keeps old
//! plugins working; changing an entry needs a new `API` version.

use serde::Deserialize;

macro_rules! permissions {
    ($($variant:ident = $name:literal),* $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
        pub enum Permission { $(#[serde(rename = $name)] $variant),* }

        impl Permission {
            pub fn name(self) -> &'static str {
                match self { $(Self::$variant => $name),* }
            }
        }
    };
}

permissions! {
    // Read and change what players say.
    Chat = "chat",
    // Change damage.
    Combat = "combat",
    // Change what monsters drop.
    Drops = "drops",
    // Tables in the plugin's `db` folder.
    Data = "data",
    // Scripts in the plugin's `npc` folder. These can do all that scripts can.
    Scripts = "scripts",
    // Keep data in the database.
    Store = "store",
    PlayerRead = "player.read",
    PlayerMessage = "player.message",
    // Levels, stats, zeny, HP and SP.
    PlayerChange = "player.change",
    // Give and take items, or stop their use.
    PlayerItems = "player.items",
    // Move players, or stop them from changing maps.
    PlayerWarp = "player.warp",
    WorldAnnounce = "world.announce",
    WorldItems = "world.items",
    WorldMonsters = "world.monsters",
}

impl std::fmt::Debug for Permission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Functions the server offers, and the permission each needs.
pub const FUNCTIONS: &[(&str, Option<Permission>)] = &[
    ("log", None),
    ("random", None),
    ("text", None),
    ("set_text", None),
    ("arg_count", None),
    ("arg_int", None),
    ("arg_text", None),
    ("map_name", None),
    ("monster_kind", None),
    ("store_get", Some(Permission::Store)),
    ("store_set", Some(Permission::Store)),
    ("player_name", Some(Permission::PlayerRead)),
    ("player_get", Some(Permission::PlayerRead)),
    ("count_item", Some(Permission::PlayerRead)),
    ("tell", Some(Permission::PlayerMessage)),
    ("player_set", Some(Permission::PlayerChange)),
    ("heal", Some(Permission::PlayerChange)),
    ("give_item", Some(Permission::PlayerItems)),
    ("take_item", Some(Permission::PlayerItems)),
    ("warp", Some(Permission::PlayerWarp)),
    ("announce", Some(Permission::WorldAnnounce)),
    ("drop_item", Some(Permission::WorldItems)),
    ("spawn_monster", Some(Permission::WorldMonsters)),
];

/// Functions a plugin may export, called by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Hook {
    /// (player, command): the text is what follows the command.
    Command,
    /// (player or 0, command): the result, or the text if it was set.
    ScriptCommand,
    AfterLogin,
    AfterLogout,
    /// (player): not 0 swallows the text, which can also be changed.
    BeforeChat,
    /// (player, x, y): not 0 keeps the player here. The text is the new map.
    BeforeMapChange,
    AfterMapChange,
    /// (attacker, target, damage): the new damage.
    BeforeDamage,
    /// (who died, by whom)
    AfterDeath,
    /// (player, monster, item, chance of 10,000): the new chance.
    BeforeDrop,
    /// (player, item): not 0 stops it.
    BeforeItemUse,
    AfterItemUse,
    Timer,
}

impl Hook {
    pub const ALL: [Hook; 13] = [
        Hook::Command,
        Hook::ScriptCommand,
        Hook::AfterLogin,
        Hook::AfterLogout,
        Hook::BeforeChat,
        Hook::BeforeMapChange,
        Hook::AfterMapChange,
        Hook::BeforeDamage,
        Hook::AfterDeath,
        Hook::BeforeDrop,
        Hook::BeforeItemUse,
        Hook::AfterItemUse,
        Hook::Timer,
    ];

    pub(crate) fn bit(self) -> u32 {
        1 << self as u8
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::ScriptCommand => "script_command",
            Self::AfterLogin => "after_login",
            Self::AfterLogout => "after_logout",
            Self::BeforeChat => "before_chat",
            Self::BeforeMapChange => "before_map_change",
            Self::AfterMapChange => "after_map_change",
            Self::BeforeDamage => "before_damage",
            Self::AfterDeath => "after_death",
            Self::BeforeDrop => "before_drop",
            Self::BeforeItemUse => "before_item_use",
            Self::AfterItemUse => "after_item_use",
            Self::Timer => "timer",
        }
    }

    /// The number of i32 parameters, and the result.
    pub fn signature(self) -> (usize, Option<&'static str>) {
        match self {
            Self::Command => (2, None),
            Self::ScriptCommand => (2, Some("i64")),
            Self::AfterLogin | Self::AfterLogout | Self::AfterMapChange => (1, None),
            Self::BeforeChat => (1, Some("i32")),
            Self::BeforeMapChange | Self::BeforeDamage => (3, Some("i32")),
            Self::AfterDeath | Self::AfterItemUse => (2, None),
            Self::BeforeDrop => (4, Some("i32")),
            Self::BeforeItemUse => (2, Some("i32")),
            Self::Timer => (0, None),
        }
    }

    pub(crate) fn permission(self) -> Option<Permission> {
        match self {
            Self::BeforeChat => Some(Permission::Chat),
            Self::BeforeMapChange => Some(Permission::PlayerWarp),
            Self::BeforeDamage => Some(Permission::Combat),
            Self::BeforeDrop => Some(Permission::Drops),
            Self::BeforeItemUse => Some(Permission::PlayerItems),
            _ => None,
        }
    }
}
