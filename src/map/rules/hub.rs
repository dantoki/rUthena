//! What all maps share: parties, guilds, letters, pets, castles, famous
//! players and who is online. rAthena has a second server for these; its code
//! runs here, on one thread that answers the maps.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use rusthena_cpp::{Error, Host, Json, Node, Obj, Program, Result, State, Value};
use rusthena_protocol::Bytes;
use rusthena_protocol::server::Character;
use tracing::{debug, error, info, warn};

use super::names::{self, Native, native};
use super::{Rules, Texts};
use crate::worker::{Changes, Record};

/// Guilds that gained experience and the like are written this often.
const SAVE_EVERY: Duration = Duration::from_secs(5);
const OLD_LETTERS_EVERY: Duration = Duration::from_secs(600);

/// A character, online or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub id: u32,
    pub account_id: u32,
    pub name: Vec<u8>,
    pub male: bool,
    pub job: u16,
    pub level: u16,
    pub party: u32,
    pub guild: u32,
}

impl Person {
    pub fn of(c: &Character) -> Self {
        Self {
            id: c.id,
            account_id: c.account_id,
            name: c.name.clone(),
            male: c.male,
            job: c.job,
            level: c.base_level,
            party: c.party,
            guild: c.guild,
        }
    }
}

/// Why the hub does not take new rules.
pub(crate) type Renewed = std::result::Result<(), String>;

pub(crate) enum Message {
    /// rAthena's packet to its character server, and the number of the map.
    Packet {
        from: u16,
        bytes: Vec<u8>,
    },
    /// An answer to a map that is not there any more, such as an instance.
    Missed(Bytes),
    /// Someone is on this map now.
    Arrived {
        person: Person,
        map: u16,
    },
    Left(Person),
    Created(Person),
    Deleted(u32),
    /// A map has written a record that is kept here too.
    Record(Record),
    /// The maps change over to these rules. Says why the hub does not.
    Renew(Arc<Rules>, Sender<Renewed>),
    Stop,
}

/// Where an answer goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum To {
    Map(u16),
    /// All maps but this one, or all for 0.
    AllBut(u16),
}

pub(crate) trait Outside: Send {
    fn answer(&self, to: To, packet: Bytes);
    fn save(&self, changes: Changes);
}

pub(crate) struct Hub {
    program: Arc<Program>,
    state: State,
    outside: Box<dyn Outside>,
    records: HashMap<String, BTreeMap<u32, Arc<str>>>,
    /// Parties and guilds by name, in lower case.
    names: HashMap<(String, Vec<u8>), u32>,
    /// Records that changed while the current message was handled.
    changed: BTreeMap<(String, u32), Option<Arc<str>>>,
    answers: Vec<(To, Bytes)>,
    people: HashMap<u32, Person>,
    people_by_name: HashMap<Vec<u8>, u32>,
    /// The map of everyone who is online.
    places: HashMap<u32, u16>,
    /// New rules only show whether they work, and nothing they do counts.
    trying: bool,
    started: Instant,
    texts: Arc<Texts>,
    pub(super) problems: HashSet<String>,
}

fn name_key(name: &[u8]) -> Vec<u8> {
    name.to_ascii_lowercase()
}

/// The number of the highest record there was, so none is used twice.
const LAST: &str = "last";

impl Hub {
    pub fn new(rules: &Rules, records: Vec<Record>, people: Vec<Person>, outside: Box<dyn Outside>) -> Self {
        let program = rules.hub.clone();
        let mut hub = Self {
            state: program.state(),
            program,
            outside,
            records: HashMap::new(),
            names: HashMap::new(),
            changed: BTreeMap::new(),
            answers: Vec::new(),
            people: HashMap::new(),
            people_by_name: HashMap::new(),
            places: HashMap::new(),
            trying: false,
            started: Instant::now(),
            texts: rules.texts.clone(),
            problems: HashSet::new(),
        };
        records.into_iter().for_each(|record| hub.keep(record));
        people.into_iter().for_each(|person| hub.meet(person));
        hub.rule("host_start", &mut []);
        hub
    }

    pub fn run(mut self, inbox: Receiver<Message>) {
        let mut next_save = Instant::now() + SAVE_EVERY;
        let mut next_letters = Instant::now();
        loop {
            let message = match inbox.recv_timeout(next_save.saturating_duration_since(Instant::now())) {
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Message::Stop),
            };
            let stop = matches!(message, Some(Message::Stop));
            if let Some(message) = message
                && catch_unwind(AssertUnwindSafe(|| self.handle(message))).is_err()
            {
                error!("a request about parties, guilds or letters crashed");
                self.state.recover();
            }
            if stop {
                self.guarded(|hub| _ = hub.rule("host_stop", &mut []));
            }
            let now = Instant::now();
            if stop || now >= next_save {
                next_save = now + SAVE_EVERY;
                self.guarded(|hub| _ = hub.rule("host_auctions_end", &mut []));
                self.guarded(Self::save);
            }
            if now >= next_letters {
                next_letters = now + OLD_LETTERS_EVERY;
                self.guarded(|hub| _ = hub.rule("host_old_letters", &mut []));
            }
            self.guarded(Self::finish);
            if stop {
                return;
            }
        }
    }

    /// A crash here must not end parties, guilds and letters for everyone.
    fn guarded(&mut self, act: impl FnOnce(&mut Self)) {
        if catch_unwind(AssertUnwindSafe(|| act(self))).is_err() {
            error!("saving guilds and letters crashed");
            self.state.recover();
        }
    }

    /// Changes over to new rules. Records are read again, and all else that
    /// the old ones know goes along. If anything of it would be lost, or the
    /// new rules fail, everything stays as it is.
    pub fn renew(&mut self, rules: &Rules) -> Renewed {
        if Arc::ptr_eq(&self.program, &rules.hub) {
            self.texts = rules.texts.clone();
            return Ok(());
        }
        // Nothing the new rules do may mix with what is not written yet.
        self.finish();
        let kept = self.packed().map_err(|e| format!("what it knows cannot be read: {e}"))?;
        let program = rules.hub.clone();
        let old_state = std::mem::replace(&mut self.state, program.state());
        let old_program = std::mem::replace(&mut self.program, program);
        let old_texts = std::mem::replace(&mut self.texts, rules.texts.clone());
        self.trying = true;
        let taken = catch_unwind(AssertUnwindSafe(|| self.take_over(&kept)));
        self.trying = false;
        let changed = std::mem::take(&mut self.changed);
        let problem = match taken {
            Ok(Ok(true)) if changed.is_empty() => {
                self.problems.clear();
                self.rule("host_renewed", &mut []);
                return Ok(());
            }
            Ok(Ok(true)) => "they change records as soon as they start".to_owned(),
            Ok(Ok(false)) => "they would lose something of what is under way".to_owned(),
            Ok(Err(e)) => e.to_string(),
            Err(_) => "they crash".to_owned(),
        };
        (self.state, self.program, self.texts) = (old_state, old_program, old_texts);
        Err(problem)
    }

    /// Everything the rules know that is no record.
    pub(super) fn packed(&mut self) -> Result<Json> {
        let program = self.program.clone();
        program.call(self, "host_pack", &mut [])?;
        let kept = program.global(self, "host_all_kept")?.obj()?;
        Ok(program.freeze(self, kept))
    }

    /// Whether the new rules now know all that the old ones did.
    fn take_over(&mut self, kept: &Json) -> Result<bool> {
        let program = self.program.clone();
        program.call(self, "host_start", &mut [])?;
        let into = program.global(self, "host_all_kept")?.obj()?;
        program.thaw(self, into, kept)?;
        program.call(self, "host_unpack", &mut [])?;
        Ok(self.packed()? == *kept)
    }

    /// Notes what guilds changed since the last time.
    pub fn save(&mut self) {
        self.rule("host_save", &mut []);
        self.state.collect(std::iter::empty());
    }

    /// Writes what changed.
    pub fn finish(&mut self) {
        let changed = std::mem::take(&mut self.changed);
        if !changed.is_empty() {
            let records = changed.into_iter().map(|((kind, id), data)| Record { kind, id, data }).collect();
            self.outside.save(Changes { players: vec![], records });
        }
        // Only now, so that a crash cannot leave both a full letter and a player
        // who has its contents.
        for (to, packet) in std::mem::take(&mut self.answers) {
            self.outside.answer(to, packet);
        }
    }

    pub fn handle(&mut self, message: Message) {
        match message {
            Message::Packet { from, bytes } => self.packet("host_packet", from, &bytes),
            Message::Missed(bytes) => self.packet("host_missed", 0, &bytes),
            Message::Arrived { person, map } => {
                let args = [person.id, person.party, person.guild].map(|n| Value::Int(n.into()));
                let first = self.places.insert(person.id, map).is_none();
                self.meet(person);
                if first {
                    self.rule("host_online", &mut args.clone());
                }
            }
            Message::Left(person) => {
                let args = [person.id, person.account_id, person.party, person.guild].map(|n| Value::Int(n.into()));
                self.places.remove(&person.id);
                self.meet(person);
                self.rule("host_offline", &mut args.clone());
            }
            Message::Created(person) => self.meet(person),
            Message::Deleted(id) => {
                let Some(person) = self.people.get(&id).cloned() else { return };
                let name = self.program.clone().new_text(self, rusthena_cpp::text_of(&person.name));
                let [id, account, party, guild] =
                    [person.id, person.account_id, person.party, person.guild].map(|n| Value::Int(n.into()));
                self.rule("host_deleted", &mut [id, account, party, guild, name]);
                self.people_by_name.remove(&name_key(&person.name));
                self.people.remove(&person.id);
            }
            Message::Record(record) => self.keep(record),
            Message::Renew(rules, answer) => {
                let result = self.renew(&rules);
                match &result {
                    Ok(()) => info!("the hub has the new rules"),
                    Err(e) => error!("the hub keeps its old rules: {e}"),
                }
                let _ = answer.send(result);
            }
            Message::Stop => {}
        }
    }

    fn packet(&mut self, rule: &str, from: u16, bytes: &[u8]) {
        let program = self.program.clone();
        let Ok(Value::Obj(buffer)) = program.global(self, "packet_in") else { return };
        if let Some(Node::List { values, .. }) = self.state.store.node_mut(buffer) {
            *values = bytes.iter().map(|b| Value::Int((*b).into())).collect();
        }
        self.rule(rule, &mut [Value::Int(from.into())]);
    }

    fn meet(&mut self, person: Person) {
        let key = name_key(&person.name);
        if let Some(old) = self.people.get(&person.id)
            && name_key(&old.name) != key
        {
            self.people_by_name.remove(&name_key(&old.name));
        }
        self.people_by_name.insert(key, person.id);
        let old = self.people.insert(person.id, person.clone());
        if person.guild > 0 && old.is_some_and(|old| old.male != person.male) {
            let args = [person.guild, person.account_id, person.id, person.male.into()];
            self.rule("inter_guild_sex_changed", &mut args.map(|n| Value::Int(n.into())));
        }
    }

    pub(super) fn rule(&mut self, name: &str, args: &mut [Value]) -> Value {
        let program = self.program.clone();
        match program.call(self, name, args) {
            Ok(value) => value,
            Err(e) => {
                self.complain(format!("rules: {e}"));
                Value::Null
            }
        }
    }

    fn complain(&mut self, problem: String) {
        const MOST: usize = 1000;
        if self.problems.len() < MOST && !self.problems.contains(&problem) {
            warn!("{problem}");
            self.problems.insert(problem);
        }
    }

    // Records

    fn name_in(data: &str) -> Option<Vec<u8>> {
        let data: Json = serde_json::from_str(data).ok()?;
        Some(name_key(&rusthena_cpp::bytes_of(data.get("name")?.as_str()?)))
    }

    fn keep(&mut self, record: Record) {
        let Record { kind, id, data } = record;
        let named = kind == "party" || kind == "guild";
        let old = self.records.get(&kind).and_then(|all| all.get(&id)).cloned();
        if named && let Some(name) = old.as_deref().and_then(Self::name_in) {
            self.names.remove(&(kind.clone(), name));
        }
        match data {
            Some(data) => {
                if named && let Some(name) = Self::name_in(&data) {
                    self.names.insert((kind.clone(), name), id);
                }
                self.records.entry(kind).or_default().insert(id, data);
            }
            None => {
                if let Some(all) = self.records.get_mut(&kind) {
                    all.remove(&id);
                }
            }
        }
    }

    fn change(&mut self, kind: String, id: u32, data: Option<Arc<str>>) {
        let old = self.records.get(&kind).and_then(|all| all.get(&id));
        if old == data.as_ref() {
            return;
        }
        if !self.trying {
            self.keep(Record { kind: kind.clone(), id, data: data.clone() });
        }
        self.changed.insert((kind, id), data);
    }

    /// Each kind has its own number for the last one that was used.
    fn new_number(&mut self, kind: &str) -> u32 {
        // A kind keeps its place in this list, as it is also saved by it.
        const KINDS: [&str; 8] = ["party", "guild", "pet", "homunculus", "mercenary", "elemental", "mail", "auction"];
        let place = KINDS.iter().position(|k| *k == kind).unwrap_or(KINDS.len()) as u32;
        let last = self.records.get(LAST).and_then(|all| all.get(&place)).and_then(|n| n.parse().ok()).unwrap_or(0);
        let highest = self.records.get(kind).and_then(|all| all.last_key_value()).map_or(0, |(id, _)| *id);
        let next = last.max(highest) + 1;
        self.change(LAST.to_owned(), place, Some(next.to_string().into()));
        next
    }

    fn words(&mut self, value: Value) -> Result<String> {
        self.program.clone().string(self, value)
    }

    fn deliver(&mut self, to: To, bytes: Vec<u8>) {
        if !self.trying {
            self.answers.push((to, bytes.into()));
        }
    }
}

fn number(args: &[Value], at: usize) -> Result<i64> {
    args.get(at).copied().unwrap_or(Value::Null).int()
}

fn object(args: &[Value], at: usize) -> Result<Obj> {
    args.get(at).copied().unwrap_or(Value::Null).obj()
}

impl Host for Hub {
    fn state(&mut self) -> &mut State {
        &mut self.state
    }

    fn missing(&mut self, name: &str) -> Result<Value> {
        self.complain(format!("rules: {name} does nothing yet"));
        Ok(Value::Null)
    }

    fn call(&mut self, program: &Program, function: usize, args: &mut [Value]) -> Result<Value> {
        use Native::*;
        let int = |at: usize| number(args, at);
        let id = |at: usize| Ok(u32::try_from(number(args, at)?).unwrap_or(0));
        let map = |fd: i64| u16::try_from(fd).unwrap_or(0);
        Ok(match native(function) {
            Tick => Value::Int(self.started.elapsed().as_millis() as i64),
            Time => Value::Int(chrono::Utc::now().timestamp()),
            RecordLoad => {
                let (kind, id) = (self.words(args[0])?, id(1)?);
                let Some(data) = self.records.get(&kind).and_then(|all| all.get(&id)).cloned() else {
                    return Ok(false.into());
                };
                let data: Json =
                    serde_json::from_str(&data).map_err(|e| Error::new(format!("{kind} {id} is damaged: {e}")))?;
                program.thaw(self, object(args, 2)?, &data)?;
                true.into()
            }
            RecordSave => {
                let (kind, id) = (self.words(args[0])?, id(1)?);
                let data = program.freeze(self, object(args, 2)?).to_string();
                self.change(kind, id, Some(data.into()));
                Value::Null
            }
            RecordDelete => {
                let (kind, id) = (self.words(args[0])?, id(1)?);
                self.change(kind, id, None);
                Value::Null
            }
            RecordNew => {
                let kind = self.words(args[0])?;
                Value::Int(self.new_number(&kind).into())
            }
            RecordFind => {
                let (kind, name) = (self.words(args[0])?, self.words(args[1])?);
                let key = (kind, name_key(&rusthena_cpp::bytes_of(&name)));
                Value::Int(self.names.get(&key).copied().unwrap_or(0).into())
            }
            RecordList => {
                let kind = self.words(args[0])?;
                let ids = self.records.get(&kind).into_iter().flat_map(|all| all.keys());
                let ids = ids.map(|id| Value::Int((*id).into())).collect();
                if let Some(Node::List { values, .. }) = self.state.store.node_mut(object(args, 1)?) {
                    *values = ids;
                }
                Value::Null
            }
            PersonFind => {
                let name = rusthena_cpp::bytes_of(&self.words(args[0])?);
                Value::Int(self.people_by_name.get(&name_key(&name)).copied().unwrap_or(0).into())
            }
            PersonGet => {
                let Some(person) = self.people.get(&id(0)?).cloned() else { return Ok(false.into()) };
                let into = args[1];
                let place = self.places.get(&person.id).copied().unwrap_or(0);
                for (field, value) in [
                    ("char_id", person.id),
                    ("account_id", person.account_id),
                    ("class_", person.job.into()),
                    ("level", person.level.into()),
                    ("server", place.into()),
                ] {
                    let field = program.name(field).ok_or_else(|| Error::new("no such field"))?;
                    program.set(self, into, field, Value::Int(value.into()))?;
                }
                let name = program.name("name").ok_or_else(|| Error::new("no such field"))?;
                let name = program.get(self, into, name)?.obj()?;
                let text = program.new_text(self, rusthena_cpp::text_of(&person.name));
                program.fill(self, name, text)?;
                true.into()
            }
            SendBuffer => {
                let (to, length) = (int(0)?, int(1)?.clamp(0, 1 << 16) as usize);
                let buffer = program.global(self, "packet_out")?;
                let bytes = program.bytes(self, buffer, length)?;
                self.deliver(if to > 0 { To::Map(map(to)) } else { To::AllBut(0) }, bytes);
                Value::Int(0)
            }
            SendToMap | SendToAll | SendToOthers => {
                let whole = usize::from(native(function) != SendToAll);
                let bytes = program.bytes(self, args[whole], int(whole + 1)?.clamp(0, 1 << 16) as usize)?;
                let to = match native(function) {
                    SendToAll => To::AllBut(0),
                    SendToMap if int(0)? <= 0 => return Ok(Value::Int(0)),
                    SendToMap => To::Map(map(int(0)?)),
                    _ => To::AllBut(map(int(0)?)),
                };
                self.deliver(to, bytes);
                Value::Int(1)
            }
            // Everything that waits for a time is looked at in `run`.
            AddTimer | AddTimerInterval | DeleteTimer => Value::Int(-1),
            Message => {
                let text = self.texts.shared.get(&int(args.len() - 1)?).cloned();
                program.new_text(self, text.unwrap_or_else(|| "??".into()))
            }
            IsConnected => (int(0)? > 0).into(),
            ShowError | ShowWarning | ShowFatal => {
                let text = program.format(self, args)?;
                warn!("the hub's rules say: {}", text.trim());
                Value::Null
            }
            ShowInfo | ShowStatus | ShowDebug => {
                let text = program.format(self, args)?;
                debug!("{}", text.trim());
                Value::Null
            }
            _ => return Err(Error::new(format!("{} needs a map", names::name(function)))),
        })
    }
}
