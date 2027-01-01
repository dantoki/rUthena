//! Runs NPC scripts: clicks, touch areas, events, timers, and dialogues that
//! wait for the player.

use std::sync::Arc;

use rusthena_data::Mob;
use rusthena_plugins::Hook;
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::play;
use rusthena_protocol::server::{self, Look, Vanish};
use rusthena_protocol::{Bytes, Pos};
use rusthena_script::{Program, Stop, Thread, Value, VarRef};
use tracing::warn;

use crate::map::{Effect, Map, NpcChange, sees};
use crate::npc::{FIRST_ID, Kind, Npc};
use crate::patterns::Patterns;
use crate::pc::Player;
use crate::script::ScriptHost;
use crate::waiting::Question;

/// An NPC's label that is to be run.
#[derive(Clone)]
pub struct Event {
    pub npc: Arc<Npc>,
    pub label: u32,
}

/// What a paused script waits for.
pub(crate) enum Wait {
    Nothing,
    Next,
    /// The script is over once the player closes the window.
    Close,
    /// The script carries on after the window closes.
    CloseThenGo,
    Menu(Menu),
    Input {
        var: VarRef,
        min: i64,
        max: i64,
    },
    /// `sleep2` and progress bars.
    Until {
        due: u64,
        bar: bool,
    },
    /// `query_sql`: for the database.
    Rows {
        due: u64,
        question: Question,
    },
    /// `sleep`: the script lets go of the player.
    Alone {
        due: u64,
    },
}

pub(crate) struct Menu {
    /// For each choice the client shows: its number in the script, and where
    /// to go for `menu`.
    pub choices: Vec<(i64, Option<u32>)>,
    /// Cancelling gives 255 instead of ending the script.
    pub prompt: bool,
}

/// A script that has started and not ended.
pub struct Running {
    pub(crate) thread: Thread,
    pub(crate) npc: Arc<Npc>,
    pub(crate) wait: Wait,
    /// A window with text is open. Menus and inputs close by themselves.
    pub(crate) dialogue: bool,
    /// When a player who does not answer is taken out of the dialogue.
    pub(crate) limit: Option<u64>,
}

impl Running {
    pub(crate) fn new(program: Arc<Program>, label: u32, npc: Arc<Npc>) -> Self {
        Self { thread: Thread::new(program, label), npc, wait: Wait::Nothing, dialogue: false, limit: None }
    }

    /// The NPC that keeps the player busy, or 0 if the script only waits in
    /// the background.
    pub(crate) fn talks_to(&self) -> u32 {
        match self.wait {
            Wait::Until { bar: false, .. } | Wait::Rows { .. } | Wait::Alone { .. } => 0,
            _ => self.npc.id,
        }
    }
}

/// The original's `DEFAULT_NPC_WALK_SPEED`.
const WALK_SPEED: u16 = 200;

/// An NPC on its map, with everything about it that can change.
pub(crate) struct Standing {
    pub npc: Arc<Npc>,
    pub pos: Pos,
    pub dir: u8,
    name: Option<String>,
    sprite: Option<u16>,
    enabled: bool,
    hidden: bool,
    pub cloaked: bool,
    /// Where it walks, how fast, and what it wears, if rules changed that.
    pub to: Option<Pos>,
    pub speed: u16,
    pub dress: Option<Box<play::Dress>>,
    /// The guild whose flag this is, and the number of its emblem.
    pub flag: (u32, u16),
    timer: Timer,
    /// What it listens for.
    pub patterns: Vec<Patterns>,
}

#[derive(Default)]
struct Timer {
    /// Milliseconds counted before `since`.
    counted: u64,
    since: Option<u64>,
    /// `OnTimer<ms>` labels in order.
    labels: Vec<(u64, u32)>,
    /// The player whom its events are about.
    player: Option<u32>,
}

impl Timer {
    fn value(&self, now: u64) -> u64 {
        self.counted + self.since.map_or(0, |since| now.saturating_sub(since))
    }
}

impl Standing {
    pub fn sprite(&self) -> Option<u16> {
        self.sprite
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden || !self.enabled
    }

    pub fn new(npc: Arc<Npc>) -> Self {
        let label = |(name, pc): (&rusthena_script::Symbol, &u32)| {
            Some((name.name().strip_prefix("ontimer")?.parse().ok()?, *pc))
        };
        let mut labels: Vec<_> = npc.program().into_iter().flat_map(|p| &p.labels).filter_map(label).collect();
        labels.sort_unstable();
        Self {
            pos: npc.pos,
            dir: npc.dir,
            name: None,
            sprite: npc.sprite,
            enabled: !npc.disabled,
            hidden: false,
            cloaked: false,
            to: None,
            speed: WALK_SPEED,
            dress: None,
            flag: (0, 0),
            timer: Timer { labels, ..Timer::default() },
            patterns: Vec::new(),
            npc,
        }
    }

    pub fn shown_name(&self) -> &str {
        self.name.as_deref().unwrap_or(self.npc.visible_name())
    }

    pub fn visible_to(&self, player: &Player) -> bool {
        let cloaked = player.cloaks.get(&self.npc.id).map_or(self.cloaked, |shown| !shown);
        let for_others = self.npc.owner != 0 && self.npc.owner != player.saved.character.id;
        self.enabled && !self.hidden && !cloaked && !for_others
    }

    /// Whether a monster on this cell is on the area of a script.
    pub fn touches_monsters(&self, pos: Pos) -> bool {
        let shown = self.enabled && !self.hidden && !self.cloaked && self.npc.owner == 0;
        shown
            && !matches!(self.npc.kind, Kind::Portal { .. })
            && self.npc.touch.is_some_and(|(x, y)| self.pos.x.abs_diff(pos.x) <= x && self.pos.y.abs_diff(pos.y) <= y)
    }

    pub fn set_sprite(&mut self, sprite: Option<u16>) {
        self.sprite = sprite;
    }

    pub fn look(&self, now: u64) -> Option<Bytes> {
        let name = self.shown_name().as_bytes();
        Some(match self.npc.kind {
            Kind::Portal { .. } => server::warp_portal(self.npc.id, self.npc.shown.as_bytes(), self.pos),
            _ => {
                let look = match self.to {
                    Some(to) => Look::Walk { from: self.pos, to, tick: now as u32 },
                    None => Look::Idle { pos: self.pos, dir: self.dir },
                };
                play::npc(self.npc.id, self.sprite?, name, self.speed, self.flag, self.dress.as_deref(), look)
            }
        })
    }

    pub fn timer_value(&self, now: u64) -> u64 {
        self.timer.value(now)
    }

    pub fn timer_count(&self) -> usize {
        self.timer.labels.len()
    }
}

impl Map {
    /// Runs a script until it ends or waits.
    pub(crate) fn run_script(&mut self, player: Option<u32>, running: Running, now: u64) {
        let Running { mut thread, npc, dialogue, .. } = running;
        let waits = !self.hurried;
        let mut host = ScriptHost { dialogue, waits, ..ScriptHost::new(self, now, player, npc.clone()) };
        let result = thread.run(&mut host);
        let ScriptHost { player, wait, dialogue, .. } = host;
        let mut running = Running { thread, npc, wait, dialogue, limit: None };
        let ended = match result {
            Ok(Stop::Waiting) => false,
            Ok(Stop::Ended) => true,
            Err(e) => {
                // Once is enough; players could fill the log otherwise.
                if self.game.note_problem(&e.to_string()) {
                    warn!("{e}");
                }
                if let Some(player) = player.and_then(|id| self.players.get(&id)) {
                    player.tell("This needs something the server cannot do yet.");
                }
                true
            }
        };
        if let Some(id) = player {
            self.show_quest_icons(id);
            running.limit = self.dialogue_limit(id, &running.wait).filter(|_| !ended).map(|limit| now + limit);
        }
        if let Wait::Alone { due } = running.wait
            && !ended
        {
            running.dialogue = false;
            self.sleeping.push((due, running));
            return;
        }
        if let Some(id) = player {
            self.note_talk(id);
        }
        let Some(player) = player.and_then(|id| self.players.get_mut(&id)) else {
            // Without a player, only time can wake a script.
            if let Wait::Until { due, .. } | Wait::Rows { due, .. } = running.wait
                && !ended
            {
                self.sleeping.push((due, running));
            }
            return;
        };
        player.sync(&self.game.data);
        if ended {
            player.talks_commands = None;
            if !running.dialogue {
                return;
            }
            player.send(play::wait_close(running.npc.id));
            running.wait = Wait::Close;
        }
        if matches!(running.wait, Wait::Until { bar: false, .. }) {
            player.asleep.push(running);
        } else {
            player.script = Some(running);
        }
    }

    /// Gives a waiting script its answer and lets it carry on.
    fn resume(&mut self, id: u32, mut running: Running, value: Value, now: u64) {
        running.thread.resume(value);
        self.run_script(Some(id), running, now);
    }

    /// Goes on with a script that waited for time to pass or for the database.
    fn wake_up(&mut self, player: Option<u32>, mut running: Running, now: u64) {
        match std::mem::replace(&mut running.wait, Wait::Nothing) {
            Wait::Rows { question, .. } => {
                let (npc, dialogue) = (running.npc.clone(), running.dialogue);
                let mut host = ScriptHost { dialogue, ..ScriptHost::new(self, now, player, npc) };
                crate::waiting::hand_over(&mut host, &mut running.thread, question);
            }
            _ => running.thread.resume(Value::Int(0)),
        }
        self.run_script(player, running, now);
    }

    pub(crate) fn click(&mut self, id: u32, npc: u32, now: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let near = |s: &&Standing| s.sprite.is_some() && sees(s.pos, player.saved.pos) && s.visible_to(player);
        let Some(npc) = self.npcs.get(&npc).filter(near).map(|s| s.npc.clone()) else {
            return;
        };
        match &npc.kind {
            Kind::Portal { .. } => {}
            Kind::Shop(_) if self.engine.rules.is_some() => self.click_shop(id, npc.id),
            Kind::Shop(_) => {
                player.shop = Some(npc.id);
                player.send(play::shop_choice(npc.id));
            }
            Kind::Script(program) => {
                player.talks_commands = None;
                let running = Running::new(program.clone(), 0, npc.clone());
                self.stop_walk(id);
                self.run_script(Some(id), running, now);
            }
        }
    }

    /// Handles the player's answer to a dialogue.
    pub(crate) fn answer(&mut self, id: u32, request: MapRequest, now: u64) {
        self.take_answer(id, request, now);
        self.note_talk(id);
    }

    fn take_answer(&mut self, id: u32, request: MapRequest, now: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let Some(mut running) = player.script.take() else {
            return;
        };
        let about = match &request {
            MapRequest::NpcNext { id }
            | MapRequest::NpcClose { id }
            | MapRequest::NpcMenu { id, .. }
            | MapRequest::NpcNumber { id, .. }
            | MapRequest::NpcText { id, .. } => *id,
            _ => running.npc.id,
        };
        if about != running.npc.id {
            player.script = Some(running);
            return;
        }
        let wait = std::mem::replace(&mut running.wait, Wait::Nothing);
        match (wait, request) {
            (Wait::Next, MapRequest::NpcNext { .. }) => self.resume(id, running, Value::Int(0), now),
            (Wait::Close, MapRequest::NpcClose { .. }) => {}
            (Wait::CloseThenGo, MapRequest::NpcClose { .. }) => {
                running.dialogue = false;
                self.resume(id, running, Value::Int(0), now);
            }
            (Wait::Menu(menu), MapRequest::NpcMenu { choice, .. }) => {
                const CANCEL: u8 = u8::MAX;
                if choice == CANCEL {
                    if menu.prompt {
                        self.resume(id, running, Value::Int(CANCEL.into()), now);
                    }
                    // Otherwise the script ends; the client closed the window.
                    return;
                }
                let Some((number, label)) = usize::from(choice).checked_sub(1).and_then(|c| menu.choices.get(c)) else {
                    running.wait = Wait::Menu(menu); // not one of the choices
                    player.script = Some(running);
                    return;
                };
                player.temp.set(VarRef::named("@menu", 0, 0), Value::Int(*number));
                if let Some(label) = label {
                    running.thread.jump(*label);
                }
                self.resume(id, running, Value::Int(*number), now);
            }
            (Wait::Input { var, min, max }, MapRequest::NpcNumber { value, .. }) if !var.text => {
                let value = i64::from(value);
                self.input(id, running, var, Value::Int(value.min(max).max(min)), value, (min, max), now);
            }
            (Wait::Input { var, min, max }, MapRequest::NpcText { text, .. }) if var.text => {
                let len = text.len() as i64;
                let text = Value::text(String::from_utf8_lossy(&text));
                self.input(id, running, var, text, len, (min, max), now);
            }
            (Wait::Until { due, bar: true }, MapRequest::ProgressDone) if due <= now + 500 => {
                self.resume(id, running, Value::Int(0), now);
            }
            (wait, _) => {
                running.wait = wait;
                player.script = Some(running);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn input(
        &mut self,
        id: u32,
        mut running: Running,
        var: VarRef,
        value: Value,
        size: i64,
        (min, max): (i64, i64),
        now: u64,
    ) {
        let npc = running.npc.clone();
        let mut host = ScriptHost { dialogue: true, ..ScriptHost::new(self, now, Some(id), npc) };
        if let Err(e) = running.thread.write(&mut host, var, value) {
            warn!("input: {e}");
            return;
        }
        let outside = i64::from(size > max) - i64::from(size < min);
        self.resume(id, running, Value::Int(outside), now);
    }

    /// Ends whatever the player is doing with an NPC.
    pub(crate) fn close_script(&mut self, id: u32) {
        self.note_talk(id);
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if let Some(running) = player.script.take()
            && (running.dialogue || matches!(running.wait, Wait::Menu(_) | Wait::Input { .. }))
        {
            player.send(play::wait_close(running.npc.id));
        }
    }

    /// Walking away from a progress bar cancels it.
    pub(crate) fn cancel_progress(&mut self, id: u32) {
        if let Some(player) = self.players.get_mut(&id)
            && matches!(player.script.as_ref().map(|s| &s.wait), Some(Wait::Until { bar: true, .. }))
        {
            player.script = None;
            player.send(play::progress_cancelled());
            self.note_talk(id);
        }
    }

    // Events

    /// Runs an event with this player attached on the next tick, or after what
    /// the player is doing now. Never at once, so scripts cannot pile up.
    pub(crate) fn player_event(&mut self, id: u32, event: Event) {
        const MOST: usize = 256;
        if let Some(player) = self.players.get_mut(&id).filter(|p| p.events.len() < MOST) {
            player.events.push_back(event);
        }
    }

    pub(crate) fn player_events(&mut self, id: u32, label: &str) {
        let game = self.game.clone();
        for (npc, label) in game.npcs.listeners(label) {
            self.player_event(id, Event { npc: npc.clone(), label });
        }
    }

    fn next_event(&mut self, id: u32, now: u64) {
        let idle = self.players.get_mut(&id).filter(|p| p.loaded && p.script.is_none());
        if let Some(event) = idle.and_then(|p| p.events.pop_front())
            && let Some(program) = event.npc.program().cloned()
            && self.still_touches(id, &event)
        {
            self.run_script(Some(id), Running::new(program, event.label, event.npc), now);
        }
    }

    /// Whether the player still stands where an `OnTouch` was about, or the
    /// event is another one.
    fn still_touches(&self, id: u32, event: &Event) -> bool {
        let is = |label| event.npc.label(label) == Some(event.label);
        let Some((dx, dy)) = event.npc.touch.filter(|_| is("OnTouch") || is("OnTouch_")) else { return true };
        let (Some(player), Some(s)) = (self.players.get(&id), self.npcs.get(&event.npc.id)) else { return false };
        let pos = player.pos();
        s.pos.x.abs_diff(pos.x) <= dx && s.pos.y.abs_diff(pos.y) <= dy && s.visible_to(player)
    }

    pub(crate) fn killed_event(&mut self, event: Option<Arc<str>>, killer: Option<u32>, mob: &Mob) {
        if let Some(player) = killer.and_then(|id| self.players.get_mut(&id)) {
            player.killed = mob.id;
        }
        let game = self.game.clone();
        match (event, killer) {
            (Some(event), killer) => {
                let Some((npc, label)) = game.npc_event(&event) else {
                    return;
                };
                let event = Event { npc: npc.clone(), label };
                match killer {
                    Some(id) => self.player_event(id, event),
                    None => self.events.push_back(event),
                }
            }
            (None, Some(id)) => self.player_events(id, "OnNPCKillEvent"),
            (None, None) => {}
        }
    }

    /// Runs this label of every NPC on the map at once.
    pub(crate) fn run_label(&mut self, label: &str, now: u64) {
        let listens = |npc: &Arc<Npc>| Some(Event { npc: npc.clone(), label: npc.label(label)? });
        let mut events: Vec<Event> = self.npcs.values().filter_map(|s| listens(&s.npc)).collect();
        events.sort_unstable_by_key(|e| e.npc.id);
        for event in events {
            if let Some(program) = event.npc.program().cloned() {
                self.run_script(None, Running::new(program, event.label, event.npc), now);
            }
        }
    }

    /// Runs logout scripts. They cannot wait for anything.
    pub(crate) fn farewell(&mut self, id: u32, now: u64) {
        let game = self.game.clone();
        if !self.players.get(&id).is_some_and(|p| p.greeted) {
            return;
        }
        self.clock = now;
        self.hurried = true;
        self.after(Hook::AfterLogout, &[id], "");
        for (npc, label) in game.npcs.listeners("OnPCLogoutEvent") {
            if let Some(player) = self.players.get_mut(&id) {
                player.script = None;
            }
            if let Some(program) = npc.program().cloned() {
                self.run_script(Some(id), Running::new(program, label, npc.clone()), now);
            }
        }
        self.quit_battle(id, now);
        self.hurried = false;
        // The player is leaving, so warps and the like no longer matter.
        self.effects.retain(
            |e| !matches!(e, Effect::Warp { account_id, .. } | Effect::Leave { account_id, .. } if *account_id == id),
        );
    }

    /// Runs an event at once, as `donpcevent` does. What it does is done when
    /// the calling script goes on. Two that call each other end in the queue.
    pub(crate) fn run_event(&mut self, event: Event, now: u64) {
        const DEEPEST: u8 = 8;
        if self.nested >= DEEPEST {
            return self.events.push_back(event);
        }
        let Some(program) = event.npc.program().cloned() else { return };
        self.nested += 1;
        self.run_script(None, Running::new(program, event.label, event.npc), now);
        self.nested -= 1;
    }

    /// Somebody who quits in the middle of a battleground leaves the team, and
    /// comes back where the way there began.
    fn quit_battle(&mut self, id: u32, now: u64) {
        let is_in = self.exits.as_ref().is_some_and(|e| e.battlegrounds.knows(id));
        let Some(player) = self.players.get_mut(&id).filter(|_| is_in) else { return };
        player.script = None;
        player.events.clear();
        let before = self.effects.len();
        self.unit_rule("host_bg_quit", id, &[]);
        let way = self.effects.iter().skip(before).find_map(|e| match e {
            Effect::Warp { account_id, map, pos } if *account_id == id => Some((map.clone(), *pos)),
            _ => None,
        });
        let Some(player) = self.players.get_mut(&id) else { return };
        player.returns = way;
        for event in std::mem::take(&mut player.events) {
            if let Some(program) = event.npc.program().cloned() {
                self.run_script(Some(id), Running::new(program, event.label, event.npc), now);
            }
            if let Some(player) = self.players.get_mut(&id) {
                player.script = None;
            }
        }
    }

    /// Continues scripts whose time has come and starts queued events.
    pub(crate) fn run_events(&mut self, now: u64) {
        self.dismiss_guides(now);
        let mut due = Vec::new();
        let mut index = 0;
        while index < self.sleeping.len() {
            if self.sleeping[index].0 <= now {
                due.push(self.sleeping.swap_remove(index).1);
            } else {
                index += 1;
            }
        }
        for running in due {
            self.wake_up(None, running, now);
        }
        self.run_joining(now);
        // Events raised while these run wait for the next tick, so two that
        // call each other cannot stall the map.
        for event in std::mem::take(&mut self.events) {
            if let Some(program) = event.npc.program().cloned() {
                self.run_script(None, Running::new(program, event.label, event.npc), now);
            }
        }
        let left = |p: &&Player| p.script.as_ref().and_then(|s| s.limit).is_some_and(|limit| limit <= now);
        for id in self.players.values().filter(left).map(Player::id).collect::<Vec<_>>() {
            self.close_script(id);
        }
        for id in self
            .players
            .values()
            .filter(|p| p.timers.iter().any(|(at, _)| *at <= now))
            .map(Player::id)
            .collect::<Vec<_>>()
        {
            self.run_player_timers(id, now);
        }
        let up = |r: &Running| matches!(r.wait, Wait::Until { due, .. } if due <= now);
        let sleepers = self.players.values().filter(|p| p.asleep.iter().any(up));
        for id in sleepers.map(Player::id).collect::<Vec<_>>() {
            self.end_sleep(id, now);
        }
        let awake = |p: &&Player| match &p.script {
            Some(running) => matches!(running.wait, Wait::Rows { due, .. } if due <= now),
            None => p.beneath.is_some() || p.loaded && !p.events.is_empty(),
        };
        let ids: Vec<u32> = self.players.values().filter(awake).map(Player::id).collect();
        for id in ids {
            let Some(player) = self.players.get_mut(&id) else { continue };
            match player.script.take() {
                Some(running) => self.wake_up(Some(id), running, now),
                None if player.beneath.is_some() => {
                    player.script = player.beneath.take().map(|running| *running);
                    self.note_talk(id);
                }
                None => self.next_event(id, now),
            }
        }
    }

    /// Goes on with the scripts of a player whose `sleep2` is over, even in
    /// the middle of a conversation with another NPC.
    fn end_sleep(&mut self, id: u32, now: u64) {
        let Some(player) = self.players.get_mut(&id) else { return };
        let is_due = |r: &mut Running| matches!(r.wait, Wait::Until { due, .. } if due <= now);
        for running in player.asleep.extract_if(.., is_due).collect::<Vec<_>>() {
            let Some(player) = self.players.get_mut(&id) else { return };
            let before = player.script.take();
            self.wake_up(Some(id), running, now);
            let Some(player) = self.players.get_mut(&id) else { return };
            match (&player.script, before) {
                (Some(_), Some(before)) => player.beneath = Some(Box::new(before)),
                (None, before) => player.script = before,
                (Some(_), None) => {}
            }
            self.note_talk(id);
        }
    }

    /// `addtimer`.
    fn run_player_timers(&mut self, id: u32, now: u64) {
        let game = self.game.clone();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let (due, later) = std::mem::take(&mut player.timers).into_iter().partition(|(at, _)| *at <= now);
        player.timers = later;
        let due: Vec<(u64, String)> = due;
        for (_, event) in due {
            if let Some((npc, label)) = game.npc_event(&event) {
                self.player_event(id, Event { npc: npc.clone(), label });
            }
        }
    }

    pub(crate) fn run_timers(&mut self, now: u64) {
        if self.timers.is_empty() {
            return;
        }
        let ids: Vec<u32> = self.timers.iter().copied().collect();
        for id in ids {
            let Some(standing) = self.npcs.get_mut(&id) else {
                self.timers.remove(&id);
                continue;
            };
            let timer = &mut standing.timer;
            let (before, value) = (timer.counted, timer.value(now));
            for (_, label) in timer.labels.iter().filter(|(at, _)| (before..value).contains(at)) {
                let event = Event { npc: standing.npc.clone(), label: *label };
                match timer.player {
                    // The original skips the event of one who is gone.
                    Some(player) => {
                        if let Some(player) = self.players.get_mut(&player) {
                            player.events.push_back(event);
                        }
                    }
                    None => self.events.push_back(event),
                }
            }
            timer.counted = value;
            timer.since = Some(now);
            if timer.labels.last().is_none_or(|(at, _)| *at < value) {
                self.timers.remove(&id);
                timer.since = None;
            }
        }
    }

    // Changes to NPCs

    /// Shows the emblem of a guild on a flag.
    pub(crate) fn hoist(&mut self, id: u32, flag: (u32, u16)) {
        let Some(standing) = self.npcs.get_mut(&id).filter(|s| s.flag != flag) else {
            return;
        };
        standing.flag = flag;
        let packet = play::emblem(id, flag.0, flag.1);
        let Some(standing) = self.npcs.get(&id) else {
            return;
        };
        self.near(standing.pos).filter(|p| standing.visible_to(p)).for_each(|p| p.send(packet.clone()));
    }

    pub(crate) fn change_npc(&mut self, id: u32, change: NpcChange, now: u64) {
        if let NpcChange::Flag(guild) = change {
            let emblem = if guild == 0 { 0 } else { self.emblem_of(guild) };
            return self.hoist(id, (guild, emblem));
        }
        let Some(standing) = self.npcs.get(&id) else {
            return;
        };
        let old = standing.pos;
        let seen = |map: &Self, pos: Pos| -> Vec<u32> {
            let Some(s) = map.npcs.get(&id) else {
                return vec![];
            };
            map.near(pos).filter(|p| s.visible_to(p)).map(Player::id).collect()
        };
        let before = seen(self, old);
        let Some(standing) = self.npcs.get_mut(&id) else {
            return;
        };
        let mut redraw = false;
        match change {
            NpcChange::Enable(on) => {
                standing.enabled = on;
                standing.hidden &= !on;
            }
            NpcChange::Hide(on) => standing.hidden = on,
            NpcChange::Cloak(on) => standing.cloaked = on,
            NpcChange::Look { name, sprite } => {
                standing.name = name.or(standing.name.take());
                standing.sprite = sprite.or(standing.sprite);
                redraw = true;
            }
            NpcChange::Move(pos, dir) => {
                standing.pos = pos;
                standing.dir = dir.unwrap_or(standing.dir);
                self.npc_grid.shift(id, old, pos);
                redraw = true;
            }
            NpcChange::StartTimer { from } => {
                if let Some(from) = from {
                    standing.timer.counted = from;
                }
                standing.timer.since = Some(now);
                self.timers.insert(id);
            }
            NpcChange::AttachTimer(player) => standing.timer.player = player,
            NpcChange::StopTimer => {
                standing.timer.counted = standing.timer.value(now);
                standing.timer.since = None;
                self.timers.remove(&id);
            }
            NpcChange::SetTimer(value) => {
                standing.timer.counted = value;
                standing.timer.since = standing.timer.since.map(|_| now);
            }
            NpcChange::Flag(_) => {}
        }
        let pos = standing.pos;
        let after = seen(self, pos);
        let look = self.npcs.get(&id).and_then(|s| s.look(now));
        for p in before.iter().filter(|p| redraw || !after.contains(p)).filter_map(|p| self.players.get(p)) {
            p.send(server::vanish(id, Vanish::OutOfSight));
        }
        if let Some(look) = look {
            for p in after.iter().filter(|p| redraw || !before.contains(p)).filter_map(|p| self.players.get(p)) {
                p.send(look.clone());
            }
        }
        // Someone may already stand where it appeared.
        if self.touchable.contains(&id) {
            for p in after {
                if !before.contains(&p) && self.players.get(&p).is_some_and(|p| p.walk.is_none()) {
                    self.touch(p);
                }
            }
        }
    }

    /// Shows or hides an NPC for one player.
    pub(crate) fn cloak_for(&mut self, player: u32, npc: u32, shown: bool) {
        let (Some(p), Some(s)) = (self.players.get_mut(&player), self.npcs.get(&npc)) else {
            return;
        };
        let before = s.visible_to(p);
        p.cloaks.insert(npc, shown);
        let after = s.visible_to(p);
        if before == after || !sees(p.pos(), s.pos) {
            return;
        }
        if !after {
            p.send(server::vanish(npc, Vanish::OutOfSight));
        } else if let Some(look) = s.look(self.clock) {
            p.send(look);
        }
        if after && self.touchable.contains(&npc) {
            self.touch(player);
        }
    }
}

/// Whether an NPC exists in the world or only lends its id to item scripts.
pub(crate) fn is_real(npc: &Npc) -> bool {
    npc.id != FIRST_ID
}
