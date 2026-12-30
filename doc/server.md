# Running a server

How to install, upgrade and back up a live server. To only try it out, the
[quick start](../README.md#quick-start) is enough.

- [Docker, on Linux](#docker-on-linux)
- [Linux service](#linux-service)
- [Windows](#windows)
- [Accounts](#accounts)
- [Change things while it runs](#change-things-while-it-runs)
- [Move from rAthena](#move-from-rathena)
- [Upgrade](#upgrade)
- [Before players come](#before-players-come)
- [Backups](#backups)

Pick one of the three ways below. All need the ports 6900, 6121, 5121 and 8888 open for
players (TCP). The last one is for guild emblems and settings; your client must know its
address, `http://SERVER:8888`. The database must not be reachable from the internet.

Rates and what new characters start with are in `conf/rusthena.toml`. Restart after a change.
Renewal and pre-Renewal need separate databases.

## Docker, on Linux

1. Copy `.env.example` to `.env` and set a password in it.
2. Copy `conf/rusthena.example.toml` to `conf/rusthena.toml`. Leave `database` as it is; the
   password from `.env` is used.
3. `docker compose up -d`

The server uses the network of the machine directly, so that it sees the players'
real addresses. Docker on Windows cannot do that well; use the Windows way there.

Commands from this page run as `docker compose exec rusthena rusthena add-account NAME`.
The log: `docker compose logs -f rusthena`.

## Linux service

Needs systemd and MariaDB (`apt install mariadb-server`).

1. Make the archive with `tools/deploy/package.sh`, on the same or an older Linux
   version than the server's. It ends up in `dist`.
2. Unpack it on the server, for example in `/root`, and run `sudo bash install.sh`.

This creates the database, a config with a random password, the user `rusthena`, and
the service, and starts it. To use another database or mode, give the options of
`rusthena setup`, for example:

```
sudo bash install.sh --mode pre-renewal --database mysql://user:password@host/name
```

The server is in `/opt/rusthena`. Run commands from this page there, as root:
`cd /opt/rusthena`, then `./rusthena add-account NAME`. The log: `journalctl -fu rusthena`.

## Windows

Needs [MariaDB](https://mariadb.org/download/).

1. Make the archive with `powershell -ExecutionPolicy Bypass -File tools\deploy\package.ps1`.
   It ends up in `dist`. Unpack it on the server.
2. In that folder, run `.\rusthena setup`. It asks for the database, and says what
   to do if there is none yet.
3. `.\rusthena` starts the server. Stop it with Ctrl+C, which saves everyone first.

To start it when you log in, put a shortcut to `rusthena.exe` into the folder that
Win+R, `shell:startup` opens.

## Accounts

| Command | |
|---|---|
| `rusthena add-account NAME` | Asks for a password. `--birth-date YYMMDD` is what the client asks for when a character is deleted; without it, 000000 |
| `rusthena game-master NAME` | Allows all @commands; `--remove` takes it back |
| `rusthena group NAME NUMBER` | Puts the account into a group of `conf/groups.yml` |
| `rusthena ban NAME` | For good, or with `--hours 24` |
| `rusthena unban NAME` | |
| `rusthena password NAME` | Asks for a new password |
| `rusthena reset-pin NAME` | The player chooses a new PIN |

These count from the next login. A player who is in the game stays in it: use `@ban` in the
game to throw somebody out as well.

In the game, `@ban`, `@block`, `@charban`, `@changesex`, `@accinfo` and the others of rAthena
do the same. PIN codes are off; `pin = true` in `conf/rusthena.toml` turns them on.

## Change things while it runs

| Command | Reads again | Players |
|---|---|---|
| `@reloadscript` | All of `npc`, and those of plugins | Stay where they are; open dialogues end |
| `@reloadbattleconf` | `conf/battle` and the rates in `conf/rusthena.toml` | Stay where they are; after a change of experience, drops or the strength of monsters, they load their map again |
| `@reloadmsgconf`, `@reloadmotd` | Messages | Stay where they are |
| `@reloaditemdb`, `@reloadmobdb`, `@reloadskilldb`, `@reloadatcommand` and the others | All of `db` and `rules`, `conf/groups.yml` and `conf/atcommands.yml` | Load their map again |

Everything is read and checked first, while the game goes on. If a file is broken, nothing
changes and the command says what is wrong. Ports and the database need a restart.

Parties, guilds, letters and auctions follow the new files too, and keep what is on its way.
If new `rules` cannot take that over, these parts go on with the old ones until the next
start, and the command says so. Then restart soon.

`setbattleflag` in scripts and `@setbattleflag` count at once on all maps, until the server
ends or `@reloadbattleconf` brings back what the files say. The rates of monsters are part of
their table: they change with the third argument 1, which has everyone load their map again,
or with the next `@reloadmobdb`.

The script commands `query_sql` and `query_logsql` need MariaDB. They see Rusthena's own
tables, which are not those of rAthena.

## Move from rAthena

`rusthena migrate mysql://USER:PASSWORD@HOST/DATABASE` takes over accounts, characters,
items, guilds, emblems and all else from rAthena's database. That one is only read.

1. Make a backup, and stop rAthena. Rusthena must not run either.
2. Give Rusthena a new, empty database, and set `mode` in `conf/rusthena.toml` to what rAthena used.
3. Run the command. With `-` instead of the address it reads the address from the input,
   which hides the password from other users of the machine. If rAthena crashed, characters
   may still count as online; `--ignore-online` goes on anyway.
4. Read the report. `migrate-report.txt` has every name, and what was not taken over.

Players keep their passwords and PINs, also if rAthena stored passwords as MD5. If
something goes wrong, nothing is taken over, and the command can run again.

## Upgrade

`rusthena check` loads everything as for a start, but opens no game ports and does not
change the database. It can run next to the live server, and says what is wrong.

The server updates its database tables when it starts. An older version does not
start with them any more, so going back needs the backup from before.

- **Docker:** back up, and unpack the new version into a new folder with your `.env`. There,
  `docker compose build` and take over your changes:
  `docker run --rm --user "$(id -u)" -v "$PWD:/rusthena" -v /path/to/old:/old:ro rusthena rusthena keep /old`.
  Copy your plugins, then `docker compose run --rm rusthena rusthena check` and `docker compose up -d`.
- **Linux service:** unpack the new archive and run `sudo bash install.sh`. It checks the
  new version, stops the old one, makes a backup and starts the new one. If the check
  fails, the old one just keeps running. The previous version stays in `/opt/rusthena.old`.
- **Windows:** unpack the new archive into a new folder and run
  `powershell -ExecutionPolicy Bypass -File upgrade.ps1 -From C:\path\to\old` there. It takes
  over your changes, checks them, and says what to do next.

Your config, your plugins and every file you changed in `conf`, `db`, `npc` and `rules` are
kept. Where the new version changed the same file, yours stays and the command names it.

## Before players come

- Use MariaDB. `database = "memory"` forgets everything when the server stops.
- `public_ip` must be the address players use, if the server is behind a router.
- Give only accounts you trust `game-master`; other helpers get a group of `conf/groups.yml`.
- `min_chat_delay` in `conf/battle/client.conf` slows down whispers, party and guild chat.
  Public chat has its own limit.
- Backups run every night, see below.

If the database is away for a while, players go on and the server saves again and again until
it works. If the database refuses something for good, the log says so, and what was
not saved is in a file in the folder `unsaved`. That account stays locked until the next
start, so nothing can be doubled. Look at the file before you restart.

## Watch it

`metrics_port = 9180` in `conf/rusthena.toml` has the server tell its numbers at
`http://127.0.0.1:9180/metrics`, in the format of Prometheus. It is off by default, and only
this machine can ask. `metrics_listen` changes the address, for example to one of a private
network; there is no password, so never use one that players can reach.

| Number | Look closer when |
|---|---|
| `rusthena_players`, `rusthena_map_players` | |
| `rusthena_worker_tick_seconds`, `rusthena_map_tick_seconds` | A tick needs more than 10 ms on average |
| `rusthena_worker_late_ticks_total`, `rusthena_map_late_ticks_total` | They grow: players feel it |
| `rusthena_worker_longest_tick_seconds`, `rusthena_map_longest_tick_seconds` | Since the last look |
| `rusthena_database_queue` | It keeps growing: the database is too slow or away |
| `rusthena_save_seconds`, `rusthena_failed_saves_total` | Saves fail |
| `rusthena_unsaved_total` | It is not 0: see the folder `unsaved` |
| `rusthena_panics_total` | It is not 0: the log says what crashed |
| `rusthena_uptime_seconds`, `rusthena_instances` | |

Maps of instances count for their worker, but have no line of their own.

## Backups

The scripts save the whole database while the server runs, and delete backups older
than 14 days. Copy the backups to another machine as well.

- **Docker**, in the folder of `compose.yaml`: `tools/deploy/backup.sh --docker backups 14`
- **Linux service**, every night at 5, as a line in `/etc/cron.d/rusthena`:
  `0 5 * * * root cd /opt/rusthena && ./backup.sh /var/backups/rusthena 14`
- **Windows**: `powershell -ExecutionPolicy Bypass -File backup.ps1 -Days 14`, with the Task Scheduler.

To restore, stop the server and load the backup into an **empty** database:

```
zcat backup.sql.gz | sudo mariadb rusthena
zcat backup.sql.gz | docker compose exec -T database sh -c 'mariadb -urusthena -p"$MARIADB_PASSWORD" rusthena'
```

On Windows: `mariadb -u rusthena -p rusthena`, then `source backup.sql`.
