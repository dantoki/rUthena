# RudolfEmu

A Ragnarok Online server in Rust for Linux and Windows, for the client dated
**2025-07-16**. It plays rAthena's data, NPC scripts and rules, in Renewal or
pre-Renewal, and is built around threads, transactions and sandboxed plugins.

- **Coming from rAthena?** [Where is what](doc/where-is-what.md) lists where each file went.
- [Design](doc/design.md) explains how it works and how it compares.

**Tested only with a test client so far, not yet with a real game client.** Try it with
friends before you open it to players.

| Works | Known gaps |
|---|---|
| Accounts, PIN codes, bans, character deletion | |
| Fighting, skills and status effects, by rAthena's own rules | Not every skill was tried |
| Equipment, refining, cards, storage, mail | |
| Trade, vending, buying stores, auto-trade, NPC and cash shops | Catalog of shops on other maps; the Sale tab of the cash shop |
| Parties, guilds, friends, clans, chat channels | Guild storage stays closed in pre-Renewal, as in rAthena with this client |
| Castles, monster skills, pets, homunculi, mercenaries, elementals | Battleground queue |
| Quests, achievements, instances | A script that needs something missing stops with a message in the log |

## Try it

Needs [Rust](https://rustup.rs).

```
cargo run --release -- setup --database memory
cargo run --release
```

This starts without a database and creates the accounts `test1` and `test2`
with the password `test`. `test1` is a game master; type `@help` in the game. Point your client's
`clientinfo.xml` at the server's address, port 6900.

## Run a server

Pick one of the three ways below. All need the ports 6900, 6121, 5121 and 8888 open for
players (TCP). The last one is for guild emblems and settings; your client must know its
address, `http://SERVER:8888`. The database must not be reachable from the internet.

Rates and what new characters start with are in `conf/rudolf.toml`. Restart after a change.
Renewal and pre-Renewal need separate databases.

### Docker, on Linux

1. Copy `.env.example` to `.env` and set a password in it.
2. Copy `conf/rudolf.example.toml` to `conf/rudolf.toml`. Leave `database` as it is; the
   password from `.env` is used.
3. `docker compose up -d`

The server uses the network of the machine directly, so that it sees the players'
real addresses. Docker on Windows cannot do that well; use the Windows way there.

Commands from this page run as `docker compose exec rudolf rudolf add-account NAME`.
The log: `docker compose logs -f rudolf`.

### Linux service

Needs systemd and MariaDB (`apt install mariadb-server`).

1. Make the archive with `tools/deploy/package.sh`, on the same or an older Linux
   version than the server's. It ends up in `dist`.
2. Unpack it on the server, for example in `/root`, and run `sudo bash install.sh`.

This creates the database, a config with a random password, the user `rudolf`, and
the service, and starts it. To use another database or mode, give the options of
`rudolf setup`, for example:

```
sudo bash install.sh --mode pre-renewal --database mysql://user:password@host/name
```

The server is in `/opt/rudolf`. Run commands from this page there, as root:
`cd /opt/rudolf`, then `./rudolf add-account NAME`. The log: `journalctl -fu rudolf`.

### Windows

Needs [MariaDB](https://mariadb.org/download/).

1. Make the archive with `powershell -ExecutionPolicy Bypass -File tools\deploy\package.ps1`.
   It ends up in `dist`. Unpack it on the server.
2. In that folder, run `.\rudolf setup`. It asks for the database, and says what
   to do if there is none yet.
3. `.\rudolf` starts the server. Stop it with Ctrl+C, which saves everyone first.

To start it when you log in, put a shortcut to `rudolf.exe` into the folder that
Win+R, `shell:startup` opens.

## Accounts

| Command | |
|---|---|
| `rudolf add-account NAME` | Asks for a password. `--birth-date YYMMDD` is what the client asks for when a character is deleted; without it, 000000 |
| `rudolf game-master NAME` | Allows @commands; `--remove` takes it back |
| `rudolf ban NAME` | For good, or with `--hours 24` |
| `rudolf unban NAME` | |
| `rudolf password NAME` | Asks for a new password |
| `rudolf reset-pin NAME` | The player chooses a new PIN |

These count from the next login. A player who is in the game stays in it.

## Move from rAthena

`rudolf migrate mysql://USER:PASSWORD@HOST/DATABASE` takes over accounts, characters,
items, guilds, emblems and all else from rAthena's database. That one is only read.

1. Make a backup, and stop rAthena. Rudolf must not run either.
2. Give Rudolf a new, empty database, and set `mode` in `conf/rudolf.toml` to what rAthena used.
3. Run the command. With `-` instead of the address it reads the address from the input,
   which hides the password from other users of the machine. If rAthena crashed, characters
   may still count as online; `--ignore-online` goes on anyway.
4. Read the report. `migrate-report.txt` has every name, and what was not taken over.

Players keep their passwords and PINs, also if rAthena stored passwords as MD5. If
something goes wrong, nothing is taken over, and the command can run again.

## Upgrade

`rudolf check` loads everything as for a start, but opens no game ports and does not
change the database. It can run next to the live server, and says what is wrong.

The server updates its database tables when it starts. An older version does not
start with them any more, so going back needs the backup from before.

- **Docker:** back up, and unpack the new version into a new folder with your `.env`. There,
  `docker compose build` and take over your changes:
  `docker run --rm --user "$(id -u)" -v "$PWD:/rudolf" -v /path/to/old:/old:ro rudolf rudolf keep /old`.
  Copy your plugins, then `docker compose run --rm rudolf rudolf check` and `docker compose up -d`.
- **Linux service:** unpack the new archive and run `sudo bash install.sh`. It checks the
  new version, stops the old one, makes a backup and starts the new one. If the check
  fails, the old one just keeps running. The previous version stays in `/opt/rudolf.old`.
- **Windows:** unpack the new archive into a new folder and run
  `powershell -ExecutionPolicy Bypass -File upgrade.ps1 -From C:\path\to\old` there. It takes
  over your changes, checks them, and says what to do next.

Your config, your plugins and every file you changed in `conf`, `db`, `npc` and `rules` are
kept. Where the new version changed the same file, yours stays and the command names it.

## Backups

The scripts save the whole database while the server runs, and delete backups older
than 14 days. Copy the backups to another machine as well.

- **Docker**, in the folder of `compose.yaml`: `tools/deploy/backup.sh --docker backups 14`
- **Linux service**, every night at 5, as a line in `/etc/cron.d/rudolf`:
  `0 5 * * * root cd /opt/rudolf && ./backup.sh /var/backups/rudolf 14`
- **Windows**: `powershell -ExecutionPolicy Bypass -File backup.ps1 -Days 14`, with the Task Scheduler.

To restore, stop the server and load the backup into an **empty** database:

```
zcat backup.sql.gz | sudo mariadb rudolf
zcat backup.sql.gz | docker compose exec -T database sh -c 'mariadb -urudolf -p"$MARIADB_PASSWORD" rudolf'
```

On Windows: `mariadb -u rudolf -p rudolf`, then `source backup.sql`.

## Plugins

Mods go into [plugins](plugins/README.md) and are enabled in `conf/rudolf.toml`. They
run in a sandbox and need no rebuild. [lucky-drops](plugins/lucky-drops) is a sample.

## Change the game

As in rAthena: edit, then restart. No build is needed.

| To change | Edit |
|---|---|
| Items, monsters, skills and other tables | The file of that name in `db/import`: only your own entries |
| NPCs | A script in `npc/custom`, with a line in `npc/scripts_custom.conf` |
| Battle settings | `conf/import/battle_conf.txt` |
| Your own maps | `map_cache.dat` (from rAthena's `mapcache` tool) and `map_index.txt` in `db/import` |
| Formulas | rAthena's own C++ in `rules`, for example `rules/map/battle.cpp` |

`rudolf check` says what is wrong before you restart.

## Update from rAthena

```
git clone https://github.com/rathena/rathena
rudolf import path/to/rathena
```

This takes over rAthena's newest tables, scripts and rules, including fixes in its C++. Your
changes stay. Everything is checked first, and nothing is touched if that fails.
`update/last-import.md` tells what is new, and which files both you and rAthena changed;
rAthena's version of those is in `update/theirs`. `rudolf import --back` undoes it.

## Folders

| Folder | Content |
|---|---|
| `conf`, `db`, `npc` | Settings, tables and scripts, as in rAthena |
| `rules` | rAthena's C++ for fighting, skills, guilds and more, read at start |
| `src` | The server: `login`, `char`, `map`, `web`, `common` as in rAthena, and more |
| `sql-files` | Database tables; the server creates and updates them itself |
| `plugins`, `sdk` | Mods, and what they are written with |
| `tools` | Import, migration, packages and backups, test client |
| `doc` | Where is what, and the design |

## Test

```
cargo test --workspace
```

Packets and walking paths are compared with recordings from a real rAthena
server. To test against MariaDB as well, set `RUDOLF_TEST_DATABASE` to the URL
of an **empty** database, as a user who may create databases (for the tests of `migrate`).

## Licence

GPL-3.0. Game data and parts of the logic come from
[rAthena](https://github.com/rathena/rathena).
