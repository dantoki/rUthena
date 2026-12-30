# Rusthena design

A new Ragnarok Online server in Rust for Linux and Windows. It reuses rAthena's
data, NPC scripts and rules, but not its server architecture.

Measurements are from rAthena `1c33058` (2 Dec 2026) and Hercules `131b519` (7 Dec 2026).

## 1. Goals

| Goal | How we know it is met |
|---|---|
| Renewal and pre-Renewal | One program, mode chosen in config, both tested on every change |
| Plugin-style mods | A mod installs, updates and is removed without editing or recompiling the server |
| Hard to exploit | The rules in section 5 hold, and fuzz and abuse tests pass |
| Faster than rAthena | Wins the benchmark in section 6 on the same machine |
| Easy to update | One command takes over a newer rAthena, C++ fixes included, and keeps our changes |

Not goals for now: writing a client, supporting every client date, replacing the NPC script language.

## 2. Architecture

```
Clients -> network tasks -> map workers (about one per core) -> save task -> MariaDB
                                   |
                 hub: parties, guilds, mail, auctions, castles
```

- **A map has one owner.** Only its worker changes the players, monsters and items on it.
- **Workers send messages.** They never reach into another map's state.
- **Changing maps is a handover.** A player is always owned by exactly one map.
- **Workers never wait** on the database, disk or network.
- **Maps can move** between workers to balance load.
- **One program to start with**, covering login, char and map. It can be split up later.

Known limit: the actions on a single map run on one core. Building the packets for a crowd
is spread over several.

## 3. Renewal and pre-Renewal

rAthena picks the mode at compile time. Here it is a line in the config. The rules are
read with or without `RENEWAL` when the server starts, so one program does both.

- One mode per running world. Each mode needs its own database, because items, stats and
  balance differ.
- Tests of the rules run in both modes.

### rAthena's rules, interpreted

Fighting, skills, status effects, items, trade, parties, guilds and more are rAthena's own
C++ files in `rules`. `src/cpp` reads them at start and turns them into compact code for a
small virtual machine. What makes a server fast or safe is written anew in Rust: network,
maps, movement, visibility, monsters, saving. `src/map/rules` joins the two.

- rAthena's fixes to its formulas arrive with an import, without anyone porting them.
- Rules cannot corrupt memory. A mistake in one ends that action with a message.
- Everything one action changes is saved in one transaction, or not at all.
- Interpreting costs time. Moving and seeing others, which is most of the load, does not
  use it; heavy fighting does.

## 4. Plugins

Hercules plugins are native libraries that hook server functions before or after
they run. That is powerful, but a plugin shares the server's memory, so a bad one
can crash or corrupt it. Plugins also depend on the server's internal structures.

We keep the before/after idea and change the packaging:

| Layer | Used for | Reload while running |
|---|---|---|
| 1. Own tables | Items, monsters, rates, skill values | Planned; needs a restart today |
| 2. NPC scripts | NPCs, quests, events | Planned; needs a restart today |
| 3. WebAssembly plugins | New commands, formulas, systems; skills later | Yes, between ticks |
| 4. Built-in Rust modules | Rare cases needing full speed | No, needs a rebuild |

Why WebAssembly for layer 3: the same plugin file works on Linux and Windows, it is
isolated from server memory, and its time and memory can be capped. Native Rust
libraries have no stable binary interface, so they would break on compiler updates.

A plugin is a folder with `plugin.toml` and, all optional, `plugin.wasm`, `db/` and
`npc/`. [plugins/README.md](../plugins/README.md) describes how to install and write one.

- **Before hooks** can change or cancel an action. **After hooks** react to it.
- Hooks so far: login, logout, chat, command, script command, map change, damage,
  death, drop, item use, timer. Skill use, trade and status change have none yet.
- **The server owner grants permissions** in `conf/rusthena.toml`. What a plugin imports is
  checked when it is loaded, so a missing permission cannot be found out by a player.
- Each map worker has its own copy of a plugin. No worker waits for another, but
  shared data has to go through the plugin's saved data.
- The plugin API has its own version, separate from the server version.
- Wasmtime stays on its long-term support versions, every twelfth one.

Trade-offs: existing Hercules plugins must be rewritten. Plugins can only use the
hooks and functions we expose, unlike Hercules, which offers hooks on most functions.
Very frequent hooks such as damage cost time, so they run only when a plugin asks for them.

## 5. Security

No server can promise zero exploits. The aim is to remove whole categories and
catch the rest early.

| Threat | Protection |
|---|---|
| Malformed packets | One bounds-checked parser, `unsafe` code is forbidden in all of our crates |
| Item and zeny duplication | Each trade, mail, storage or vending action is one database transaction; every piece of equipment has a unique number |
| Crash or disconnect duplication | Player has one owner; related saves commit together |
| Speed, range and cooldown cheats | The server decides position, range, cooldown and ammo |
| Number overflow | Checked arithmetic for zeny, amounts and weight |
| Packets in the wrong state | Explicit player states, such as trading, dead or in dialogue; others are rejected |
| Floods and bots | Limits per packet type, account and IP |
| SQL injection | Parameterised queries only |
| Two servers on one database | The second one does not start |
| Stolen passwords | Argon2 hashes, limited login attempts |
| Staff abuse | Only accounts marked as game master have commands; bans and deletions are in the log as `audit` |

Planned: a ledger of where items and zeny came from, so that
duplication that slips through can be found and reversed.

The official client limits login encryption. The legacy login packet may need a
separate web login or a tunnel to protect passwords in transit.

## 6. Performance

"Faster" must be measured. We build a bot load tool that runs against both servers:

- Players spread over many maps, where we expect the largest gain.
- Players packed on one map, the hardest case.
- Heavy monster and script load.

We compare tick time (typical and worst 1%), CPU, memory and maximum players before lag.

Results of 30 December 2026, Renewal with all monsters and NPCs on both sides, players
walking. CPU is in percent of one core, for rAthena's map server alone and for our whole
program. One run per case, so small differences mean little:

| Case | Server | Typical answer | Slowest 1% | CPU | Memory |
|---|---|---|---|---|---|
| 1,000 players, spread | rAthena | 0.69 ms | 15.7 ms | 53% | 734 MB |
| | Rusthena | 0.37 ms | 1.1 ms | 63–72% | 1,084 MB |
| 400 players, one crowd | rAthena | 7.4 ms | 24 ms | 93% | 541 MB |
| | Rusthena | 6.7 ms | 13 ms | 73–77% | about 900 MB |
| 1,000 players, one crowd | rAthena | 48 ms | 466 ms | 99% | 746 MB |
| | Rusthena | 9–11 ms | 24–28 ms | 345–381% | about 1,000 MB |

rAthena is at its limit with 1,000 players in one place; Rusthena uses more cores and stays
quick. It answers faster in every case. **It needs more memory**, since every worker has its
own copy of the rules' state, and with spread players a little more CPU in total. Heavy
fighting has not been compared yet.

## 7. Staying up to date

- `rusthena import` compares three versions of each file: rAthena's old one (by the checksums in
  `rules/files.txt`), ours, and rAthena's new one. Files only rAthena changed are replaced.
  Files changed here are kept, and reported if rAthena changed them too.
- The new version is loaded in both modes before anything is replaced. `--back` undoes it.
- The report lists new and changed items, monsters and skills, and functions the rules call
  that Rust has to provide and does not.
- `rusthena keep` does the same for an upgrade of Rusthena itself.

- Packets are described in definition files by client date, so supporting a new
  client is mostly data plus handlers for new features.
- Database changes are versioned migrations applied by the server.

## 8. State

| Result | State |
|---|---|
| Walking, chat, monsters, NPC scripts | Built |
| Plugins | Built |
| Fighting, skills, status effects | Built, by rAthena's rules |
| Trade, storage, mail, vending | Built, with tests against duplication |
| Parties, guilds, castles, clans | Built |
| Pets, homunculi, mercenaries, elementals, achievements, instances | Built |
| Real client | **Open.** Everything was tested with a test client that sends the same packets |

## 9. Technology

| Part | Choice |
|---|---|
| Network and background tasks | Tokio |
| Map workers | Plain threads with a fixed tick |
| Database | MariaDB through SQLx, with an importer for rAthena databases |
| Plugins | Wasmtime |
| Web service | hyper |
| Logs | tracing |
| Licence | GPLv3, since rAthena logic and data are reused |

## 10. Decisions

1. Client: `20250716`, main branch, without packet obfuscation. rAthena has no
   obfuscation keys for this date.
2. Purpose: a live server. Correct saving, abuse protection and safe restarts
   come before new features.

## 11. Before going live

- Play with the real client first: all windows, every job, a siege.
- Passwords cross the network unencrypted, because the client sends them that way.
- Metrics are off by default; see [server.md](server.md#watch-it).
- A script that waits for an answer from another map (`donpcevent`, `getmapunits`) ends there
  if its player leaves meanwhile. Take the price or set the variable before that, then
  give the reward.
