# Plugins

A plugin is a folder here. It can add commands, change what happens in the game,
bring tables and NPC scripts, and keep its own data. The server is never rebuilt,
and the same `plugin.wasm` runs on Linux and Windows.

[lucky-drops](lucky-drops) is a complete sample.

## Install one

1. Put its folder here.
2. Start the server. It prints a line for `conf/rusthena.toml` with what the plugin wants to do.
3. If you agree, put that line under `[plugins]` and restart.

A plugin that is not listed does not run. If an update wants more than you allowed,
the server says so and does not start until you decide.

While the server runs, game masters can use `@plugins` to list plugins and
`@reloadplugins` to load new code. If something is wrong with the new code, the
old one stays. The plugin's `npc/` also needs `@reloadscript`, its `db/` a command such as
`@reloaditemdb`. Changes to `conf/rusthena.toml` and new script commands need a restart.

## What is in the folder

| File | Content |
|---|---|
| `plugin.toml` | Name, version, permissions, commands |
| `plugin.wasm` | The code. Optional: a plugin can be only tables or scripts |
| `db/*.yml` | Entries that change or add to a table, in rAthena's format |
| `npc/*.txt` | NPC scripts, all of them are loaded |

`db/re`, `db/pre-re`, `npc/re` and `npc/pre-re` are for one ruleset only.

In `db/mob_db.yml`, drops are added to the monster's own. With `Index`, counted
from 0, a drop replaces that one.

### plugin.toml

```toml
name = "lucky-drops"        # the same as the folder
version = "1.0.0"
api = 1                     # plugin interface it was written for
order = 0                   # optional; lower runs first
timer_ms = 60000            # optional; calls `timer` this often
permissions = ["drops", "player.message"]
script_commands = ["luck_of"]

[[commands]]
name = "luck"
who = "everyone"            # or "game-master", the default
help = "how lucky you are"
```

### Permissions

| Permission | Allows |
|---|---|
| `chat` | Read, change and stop chat |
| `combat` | Change damage |
| `drops` | Change drop chances |
| `data` | Its own `db` folder |
| `scripts` | Its own `npc` folder. Scripts can do everything NPCs can |
| `store` | Keep data in the database |
| `player.read` | Names, levels, stats, items |
| `player.message` | Write into a player's chat window |
| `player.change` | Levels, stats, zeny, HP, SP |
| `player.items` | Give and take items, stop their use |
| `player.warp` | Move players, stop them from changing maps |
| `world.announce` | Messages to everyone |
| `world.items` | Put items on the floor |
| `world.monsters` | Summon monsters |

Plugins cannot open files or network connections.

## Write one in Rust

```
rustup target add wasm32-unknown-unknown
cd plugins/lucky-drops
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/lucky_drops.wasm plugin.wasm
```

Copy the sample and change it. The functions you can call are described in
[sdk/src/lib.rs](../sdk/src/lib.rs). Other languages that compile to WebAssembly
work too; the names and types are in
[src/plugins/rules.rs](../src/plugins/rules.rs).

### Hooks

`before` hooks can change or stop something; `after` hooks react to it.

| Hook | Arguments | Result |
|---|---|---|
| `command` | player, number of the command | |
| `script_command` | player if any, number of the command | the value for the script |
| `after_login`, `after_logout` | player | |
| `before_chat` | player | allow or stop |
| `before_map_change` | player, x, y | allow or stop |
| `after_map_change` | player | |
| `before_damage` | attacker, target, damage | the new damage |
| `after_death` | who died, by whom | |
| `before_drop` | player, monster, item, chance of 10,000 | the new chance |
| `before_item_use` | player, item | allow or stop |
| `after_item_use` | player, item | |
| `timer` | | |

There are no hooks yet for skills, trades and status changes.

### Rules

- **Keep data with `save` and `load`.** Each map worker has its own copy of the
  plugin, so a `static` differs between maps, and it is lost after an error.
- Players and monsters are found only on the map the call is about. In `timer`
  there is no such map, so only `announce`, `log`, `save` and `load` are useful.
- A call may take about ten million instructions and 64 MB of memory. One that
  takes more is ended.
- After an error the game goes on as if the plugin had not been called. After
  five errors on one map worker, the plugin is off there until `@reloadplugins`.
- What a plugin does itself does not call its own hooks, only those of others.
