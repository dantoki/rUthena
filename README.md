# Rusthena

**A Ragnarok Online server written in Rust.** It runs rAthena's data, NPC scripts and
game rules on a new, multithreaded core, for Linux and Windows.

`Client 2025-07-16` · `Renewal and pre-Renewal` · `MariaDB` · `GPL-3.0`

> [!WARNING]
> **Only tried briefly with a real game client.** The automated tests use a test client that
> sends the same packets. Try it with friends before you open it to players.

[Quick start](#quick-start) ·
[Features](#features) ·
[Compared with rAthena](#compared-with-rathena) ·
[Customize](#customize) ·
[Running a server](doc/server.md) ·
[Where rAthena's files are](doc/where-is-what.md)

## Why Rusthena

- **Uses all your cores.** Maps are spread over several threads, so a crowd on one map
  leaves the others room.
- **Familiar.** `conf`, `db` and `npc` have the same files in the same places as in rAthena.
- **No recompiling.** Switch between Renewal and pre-Renewal with one line. Change a table,
  a script or even a damage formula, and load it with a `@reload` command or a restart.
- **Mods as plugins.** They run in a sandbox, need permission for what they do, and the
  same file works on Linux and Windows.
- **Built against exploits.** The server's own code is memory-safe Rust. Trades, mail and
  shops are saved completely or not at all, and passwords are stored as Argon2 hashes.
- **Easy to update.** One command takes over a newer rAthena, including fixes to its C++
  rules, and keeps your changes.

## Quick start

You need [Git](https://git-scm.com) and [Rust](https://rustup.rs). No database is needed to try it.

```
git clone https://github.com/dantoki/rUthena
cd rUthena
cargo run --release -- setup --database memory
cargo run --release
```

The first build takes a few minutes. The server is up when it says
`ready on ports 6900, 6121, 5121 and 8888`.

1. Point your client's `clientinfo.xml` at the server's address, port `6900`.
2. Log in as `test1` or `test2`, password `test`. They only exist without a database, and only
   while `listen` in `conf/rusthena.toml` is `127.0.0.1`, so nobody else can use them.
3. `test1` is a game master: type `@help` in the game.

Everything is forgotten when this server stops. For one that keeps its players, see
[Running a server](doc/server.md): Docker, a Linux service or Windows.

## Features

| Area | What works |
|---|---|
| **Accounts** | PIN codes (off by default), bans, several characters, delayed deletion |
| **Commands** | All of rAthena's `@commands` and `#charcommands`, with `groups.yml` and `atcommands.yml` |
| **Fighting** | Skills, status effects and formulas, by rAthena's own rules |
| **Items** | Equipment, cards, refining, random options, storage, cart, mail |
| **Trade** | Player trades, vending, buying stores, `@autotrade`, NPC and cash shops |
| **Groups** | Parties, guilds, clans, friends, chat channels, guild emblems |
| **War of Emperium** | Castles, guardians, sieges |
| **Companions** | Pets, homunculi, mercenaries, elementals |
| **Content** | rAthena's NPC scripts and all its script commands, quests, achievements, instances |

**Not there yet**

- The battleground queue across maps.
- Script commands that ask about another map, such as `getmapunits`, `checkwall` and
  `guardianinfo`, only know the map their NPC is on.
- The shop catalog across maps, and the Sale tab of the cash shop.
- Expelling a guild member who is standing in a castle on another map.

Every command runs in the automated tests, but not every use of it, nor every skill and
script, has been tried. What goes wrong is in the log.

## Compared with rAthena

rAthena is the better choice today for a server that has to work for real players now.
Rusthena is for those who want more room for crowds, easier changes and safer saving, and who
can help to test it.

| | rAthena | Rusthena | Better |
|---|---|---|---|
| **Proven with real clients** | For many years, on many servers | Barely tried | rAthena |
| **Completeness** | Everything | [Some gaps](#features) | rAthena |
| **@commands** | About 300, with permissions per group | The same, from the same files | Even |
| **Client versions** | Many | 2025-07-16 only | rAthena |
| **Community and guides** | Large | None yet | rAthena |
| **Changes while running** | Scripts, tables and settings can be reloaded | The same, and nothing changes if a file is broken | Even |
| **Memory** | 540 to 750 MB | About 1 GB | rAthena |
| **CPU, players spread out** | 53% of a core | 63 to 72% of a core | rAthena |
| **CPU, big crowds** | At its limit with one core | Uses several cores | Rusthena |
| **Answer time** | | Shorter in every case measured | Rusthena |
| **Renewal or pre-Renewal** | Chosen when compiling | One line in the config | Rusthena |
| **Changing a formula** | Compile again | Edit and restart | Rusthena |
| **Mods** | Changes to the source code | Plugins in a sandbox | Rusthena |
| **Updating** | Merge the source code by hand | One command, keeps your changes | Rusthena |
| **Memory bugs** | Possible, as in any C++ program | Largely ruled out by Rust | Rusthena |
| **Trades and vending** | Each player is saved separately | Both players are saved together or not at all | Rusthena |
| **Passwords** | Plain text by default, or MD5 | Argon2 | Rusthena |
| **Game rules** | The original | The same files, read from `rules` | Even |
| **Heavy fighting** | Compiled, so probably faster | Interpreted; **not measured yet** | Open |

### Performance

Time to answer a player, on the same PC. Renewal, all monsters and NPCs loaded, simulated
players walking around.

| Players | | rAthena | Rusthena |
|---|---|---|---|
| **1,000, spread out** | typical | 0.69 ms | **0.37 ms** |
| | slowest 1% | 15.7 ms | **1.1 ms** |
| **400 in one place** | typical | 7.4 ms | **6.7 ms** |
| | slowest 1% | 24 ms | **13 ms** |
| **1,000 in one place** | typical | 48 ms | **9–11 ms** |
| | slowest 1% | 466 ms | **24–28 ms** |

Results from 30 December 2026, one or two runs per case, so small differences mean little.
Players only walked: a siege may look different. [The design](doc/design.md#6-performance)
has CPU and memory for each case.

## Customize

Edit, then restart or use the [reload command](doc/server.md#change-things-while-it-runs) for
it. `rusthena check` tells you what is wrong before you do.

| To change | Edit |
|---|---|
| Rates, ports, Renewal or pre-Renewal, start map and items | `conf/rusthena.toml` |
| Battle settings | `conf/import/battle_conf.txt` |
| Who may use which `@command` | `conf/groups.yml` |
| Items, monsters, skills and other tables | The file of that name in `db/import`: only your own entries |
| NPCs | A script in `npc/custom`, with a line in `npc/scripts_custom.conf` |
| Your own maps | `map_cache.dat` (from rAthena's `mapcache` tool) and `map_index.txt` in `db/import` |
| Formulas | rAthena's own C++ in `rules`, for example `rules/map/battle.cpp` |

> [!NOTE]
> Exp rates, normal drop rates and the death penalty come from `conf/rusthena.toml`. The same
> settings in `conf/battle` have no effect.

### Plugins

Plugins add commands, change drops or damage, and bring their own tables and NPCs.
[Install or write one](plugins/README.md), starting from the sample
[lucky-drops](plugins/lucky-drops).

### Update from rAthena

```
git clone https://github.com/rathena/rathena
rusthena import path/to/rathena
```

Everything is checked first, and nothing is touched if that fails. Files you changed stay as
they are. `update/last-import.md` tells what is new and what to look at, and
`rusthena import --back` undoes the update.

## Commands

From the source code, write `cargo run --release --` instead of `rusthena`.

| Command | |
|---|---|
| `rusthena` | Start the server; Ctrl+C saves everyone and stops it |
| `rusthena setup` | Write the config |
| `rusthena check` | Load everything and say what is wrong, without starting |
| `rusthena add-account NAME` | Create an account; also `password`, `reset-pin`, `ban`, `unban` |
| `rusthena game-master NAME` | Allow all @commands; `rusthena group NAME NUMBER` for another group |
| `rusthena migrate ADDRESS` | Take over accounts, characters and guilds from an rAthena database |
| `rusthena import FOLDER` | Update from rAthena |
| `rusthena keep FOLDER` | Take over your changes when you upgrade Rusthena |

## Folders

| Folder | Content |
|---|---|
| `conf`, `db`, `npc` | Settings, tables and scripts, as in rAthena |
| `rules` | rAthena's C++ for fighting, skills, guilds and more, read at start |
| `src` | The server: `login`, `char`, `map`, `web` and `common` as in rAthena, and more |
| `sql-files` | Database tables; the server creates and updates them itself |
| `plugins`, `sdk` | Mods, and what they are written with |
| `tools` | Import, migration, packages and backups, test client |
| `doc` | [Running a server](doc/server.md), [where is what](doc/where-is-what.md), [design](doc/design.md) |

## Development

```
cargo test --workspace
cargo clippy --workspace --all-targets
```

Packets and walking paths are compared with recordings from a real rAthena server. To test
against MariaDB as well, set `RUSTHENA_TEST_DATABASE` to the URL of an **empty** database, as
a user who may create databases.

Bug reports help most with what you did, the last lines of the log, and the mode (Renewal or
pre-Renewal).

## Licence and thanks

[GPL-3.0](LICENSE). The game data, NPC scripts and rules come from
[rAthena](https://github.com/rathena/rathena) and the many people who worked on it. The idea of
plugins comes from [Hercules](https://github.com/HerculesWS/Hercules).

Rusthena is not connected to Gravity, the maker of Ragnarok Online. It contains no game client.
