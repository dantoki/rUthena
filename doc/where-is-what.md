# Where is what

For people who know rAthena. `conf`, `db` and `npc` have the same files in the same
places. Edit them there, then restart or use a [reload command](server.md#change-things-while-it-runs);
an update keeps your changes.

## Settings, tables and scripts

| In rAthena | Here |
|---|---|
| `conf/login_athena.conf`, `char_athena.conf`, `map_athena.conf`, `inter_athena.conf` | One file, `conf/rusthena.toml` |
| `conf/battle/*.conf` | The same. Rates and the experience lost by dying are in `conf/rusthena.toml` |
| | `conf/battle/rustemu.conf`: settings only this server has. All are off, which plays like rAthena |
| `conf/import/battle_conf.txt` | The same; what is in there wins |
| `conf/msg_conf/map_msg.conf` | The same |
| `conf/groups.yml`, `conf/atcommands.yml`, `conf/motd.txt` | The same. `rusthena group NAME NUMBER` sets an account's group |
| The table `db_roulette` | `db/roulette_db.txt` |
| `db/`, `db/re`, `db/pre-re` | The same |
| `db/import/*.yml` | The same: your own entries, which add to the others or change them. |
| `db/import/map_cache.dat`, `map_index.txt` | The same, for your own maps. Make the first with rAthena's `mapcache` tool |
| `npc/` and its `scripts_*.conf` | The same. Your own scripts go into `npc/custom`, with a line in `npc/scripts_custom.conf` |
| `sql-files/` | `sql-files/`, but the server creates and updates its tables itself |
| `src/custom/` and source mods | `plugins/`, without a rebuild |
| `doc/script_commands.txt` and others | Still right; see rAthena's own `doc` folder |

## Code

`rules/` is rAthena's own C++ for fighting, skills, items, parties, guilds and more. The
server reads it when it starts, so a changed formula needs a restart, not a build.
`src/` is this server.

| In rAthena | Here |
|---|---|
| `src/login/login.cpp` | `src/login/login.rs` |
| `src/login/account.cpp`, `src/common/sql.cpp` | `src/common/db.rs` |
| `src/common/socket.cpp` | `src/common/net.rs` |
| `src/char/char.cpp` | `src/char/char.rs` |
| `src/char/int_*.cpp` (parties, guilds, mail, auctions …) | `rules/char/int_*.cpp`, run by `src/map/rules/hub.rs` |
| `src/web/` (emblems, settings, party search) | `src/web/web.rs` |
| `src/map/battle.cpp`, `skill.cpp`, `status.cpp`, `skills/` | `rules/map/`, the same files |
| `src/map/pc.cpp`, `party.cpp`, `guild.cpp`, `pet.cpp`, `homunculus.cpp`, `trade.cpp`, `storage.cpp`, `vending.cpp` … | `rules/map/`, the same files |
| Functions of those that are written anew here | `src/map/rules/names.rs` lists them; `host.rs` and `host.hpp` have the code |
| `src/map/map.cpp` | `src/map/map.rs`, and `worker.rs` for the threads |
| `src/map/path.cpp` | `src/map/path.rs` |
| `src/map/mob.cpp` | `src/map/mob.rs` for spawning, walking, choosing targets and drops; `rules/map/mob.cpp` for monster skills |
| `src/map/npc.cpp` | `src/map/npc.rs`, and `talk.rs` for dialogues, events and timers |
| `src/map/script.cpp` | `src/script/` is the language. Commands are in `src/map/script.rs`; those that are not there run from `rules/map/script.cpp` |
| `src/map/atcommand.cpp` | The same file in `rules/map/`. What needs the server is in `src/map/rules/command.rs`, `commands.hpp` and, for accounts, `src/server/accounts.rs`; `src/map/atcommand.rs` is for a server without rules |
| `@reload` commands | `src/map/reload.rs` |
| `src/map/clif.cpp` | `src/protocol/` has the packets, `src/server/clif.rs` the connection; the rest runs from `rules/map/clif.cpp` |
| `src/map/itemdb.cpp`, `quest.cpp` | `src/data/` reads the tables; `src/map/item.rs` and `quest.rs` use them |

## Everything else

| Folder | Content |
|---|---|
| `src/server` | The program: start, stop, `rusthena setup` and `rusthena check` |
| `src/common` | Config, database, connections, who is logged in |
| `src/map/rules` | Joins `rules/` with the maps |
| `src/cpp` | Runs the C++ in `rules/` |
| `src/plugins`, `sdk` | Loads plugins; what plugins written in Rust use |
| `tools/import` | `rusthena import`, `rusthena keep` |
| `tools/migrate` | `rusthena migrate`, for rAthena databases |
| `tools/deploy` | Packages, installation, backups |
| `tools/bot` | Test client and load test |
| `rules/constants`, `rules/files.txt`, `rules/COMMIT` | Written by `rusthena import`; do not edit |
| `update` | The last import: report, version before it, files to compare |
