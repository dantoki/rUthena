//! Numbers for whoever watches the server, as text for Prometheus. Counting
//! costs a few atomics that nobody else writes; only a look costs more.

use std::fmt::{Display, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use crate::worker::{WorldEvent, WorldHandle};

/// A tick that took longer than this is late.
pub(crate) const SLOW_TICK: Duration = Duration::from_millis(50);

static PANICS: AtomicU64 = AtomicU64::new(0);

/// Runs something that may crash, and counts it if it does.
pub(crate) fn caught<T>(act: impl FnOnce() -> T) -> Option<T> {
    let result = catch_unwind(AssertUnwindSafe(act));
    if result.is_err() {
        PANICS.fetch_add(1, Relaxed);
    }
    result.ok()
}

/// How long something took each time.
#[derive(Default)]
pub struct Times {
    count: AtomicU64,
    nanos: AtomicU64,
    /// Since the last look.
    longest: AtomicU64,
    late: AtomicU64,
}

impl Times {
    pub fn note(&self, took: Duration) {
        let nanos = took.as_nanos() as u64;
        self.count.fetch_add(1, Relaxed);
        self.nanos.fetch_add(nanos, Relaxed);
        if nanos > self.longest.load(Relaxed) {
            self.longest.store(nanos, Relaxed);
        }
        if took > SLOW_TICK {
            self.late.fetch_add(1, Relaxed);
        }
    }

    /// How many there were, their time and the longest in ms, and the late ones.
    #[cfg(test)]
    pub fn seen(&self) -> (u64, u64, u64, u64) {
        let ms = |nanos: &AtomicU64| nanos.load(Relaxed) / 1_000_000;
        (self.count.load(Relaxed), ms(&self.nanos), ms(&self.longest), self.late.load(Relaxed))
    }
}

/// What the server itself does with what comes from the world.
#[derive(Default)]
pub struct Numbers {
    sent: AtomicU64,
    done: AtomicU64,
    pub saves: Times,
    pub failed_saves: AtomicU64,
    pub lost_saves: AtomicU64,
}

/// An event is done with once this is gone.
pub struct Handling(Arc<Numbers>);

impl Drop for Handling {
    fn drop(&mut self) {
        self.0.done.fetch_add(1, Relaxed);
    }
}

/// The way of events to the server.
#[derive(Clone)]
pub(crate) struct Events {
    to: UnboundedSender<WorldEvent>,
    pub numbers: Arc<Numbers>,
}

impl Events {
    pub fn new(to: UnboundedSender<WorldEvent>) -> Self {
        Self { to, numbers: Arc::default() }
    }

    pub fn send(&self, event: WorldEvent) {
        self.numbers.sent.fetch_add(1, Relaxed);
        // Nobody listens any more when the server has ended.
        let _ = self.to.send(event);
    }
}

/// The text, one number a line.
#[derive(Default)]
struct Page(String);

impl Page {
    fn about(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(self.0, "# HELP rusthena_{name} {help}\n# TYPE rusthena_{name} {kind}");
    }

    fn number(&mut self, name: &str, label: &str, value: impl Display) {
        let _ = writeln!(self.0, "rusthena_{name}{label} {value}");
    }

    fn one(&mut self, name: &str, kind: &str, help: &str, value: impl Display) {
        self.about(name, kind, help);
        self.number(name, "", value);
    }

    fn times<'a>(&mut self, name: &str, help: &str, all: impl Iterator<Item = (&'a str, &'a Times)>) {
        self.about(name, "summary", help);
        for (label, times) in all {
            self.number(&format!("{name}_sum"), label, seconds(&times.nanos));
            self.number(&format!("{name}_count"), label, times.count.load(Relaxed));
        }
    }
}

fn seconds(nanos: &AtomicU64) -> f64 {
    Duration::from_nanos(nanos.load(Relaxed)).as_secs_f64()
}

impl WorldHandle {
    pub fn numbers(&self) -> &Arc<Numbers> {
        &self.events().numbers
    }

    /// Notes that an event is being handled, until the result is gone.
    pub fn handling(&self) -> Handling {
        Handling(self.numbers().clone())
    }

    /// Everything there is to know, for `/metrics`.
    pub fn metrics(&self) -> String {
        let mut page = Page::default();
        let game = self.game();
        page.one("uptime_seconds", "gauge", "Time since the start.", self.uptime().as_secs_f64());

        let mut maps: Vec<_> = game.maps.iter().collect();
        maps.sort_unstable_by_key(|(name, _)| *name);
        let dungeons = game.dungeons.all();
        let on = |players: &std::sync::atomic::AtomicU32| players.load(Relaxed);
        let inside: u32 = dungeons.iter().flat_map(|d| &d.places).map(|p| on(&p.info.players)).sum();
        let outside: u32 = maps.iter().map(|(_, info)| on(&info.players)).sum();
        let help = "Players in the world, with those who sell without a client.";
        page.one("players", "gauge", help, inside + outside);
        page.one("instances", "gauge", "Instances that are open.", dungeons.len());

        let workers: Vec<_> =
            self.ticks().iter().enumerate().map(|(at, times)| (format!("{{worker=\"{at}\"}}"), times)).collect();
        // Maps where nobody was yet have nothing to say.
        let ticked = maps.iter().filter(|(_, info)| info.ticks.count.load(Relaxed) > 0);
        let ticked: Vec<_> = ticked.map(|(name, info)| (format!("{{map=\"{name}\"}}"), &*info.ticks)).collect();
        page.about("map_players", "gauge", "Players on a map.");
        for (name, info) in maps.iter().filter(|(_, info)| on(&info.players) > 0) {
            page.number("map_players", &format!("{{map=\"{name}\"}}"), on(&info.players));
        }
        for (of, what, all) in [("worker", "all maps of a worker", &workers), ("map", "one map", &ticked)] {
            let each = || all.iter().map(|(label, times)| (label.as_str(), *times));
            page.times(&format!("{of}_tick_seconds"), &format!("Time for one tick of {what}."), each());
            let name = format!("{of}_late_ticks_total");
            page.about(&name, "counter", "Ticks that took longer than 50 ms.");
            each().for_each(|(label, times)| page.number(&name, label, times.late.load(Relaxed)));
            let name = format!("{of}_longest_tick_seconds");
            page.about(&name, "gauge", "The longest tick since the last look.");
            each().for_each(|(label, times)| {
                page.number(&name, label, Duration::from_nanos(times.longest.swap(0, Relaxed)).as_secs_f64());
            });
        }

        let numbers = self.numbers();
        // In this order, as both only grow.
        let done = numbers.done.load(Relaxed);
        let waiting = numbers.sent.load(Relaxed).saturating_sub(done);
        page.one("database_queue", "gauge", "Saves and other events that wait for the database.", waiting);
        page.times("save_seconds", "Saves, and how long they took.", [("", &numbers.saves)].into_iter());
        let failed = numbers.failed_saves.load(Relaxed);
        page.one("failed_saves_total", "counter", "Tries to save that failed; there is another one.", failed);
        let lost = numbers.lost_saves.load(Relaxed);
        page.one("unsaved_total", "counter", "Saves that were given up; see the folder unsaved.", lost);
        page.one("panics_total", "counter", "Crashes that the server survived.", PANICS.load(Relaxed));
        page.0
    }
}
