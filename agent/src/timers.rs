use crate::{
    alarms,
    proto::{Fields, FrameError, Message, Value},
    timer_state::{Done, Rang, Saved, Snapshot, Stamp, Store},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError},
    thread,
    time::{Duration, Instant},
};

pub const FEATURE: u64 = 8;
pub const EVENT: u32 = 115;
pub const LIST_BUTTON_RESPONSE: u32 = 61;
pub const BUTTON_COMMAND_REQUEST: u32 = 62;
pub const BUTTON_OBJECT_ID: &str = "dismiss_ringing_timers_and_alarms";
pub const MAX_TIMERS: usize = 32;
pub const MAX_RINGING: usize = 32;
pub const MAX_ID_BYTES: usize = 64;
pub const MAX_NAME_CHARS: usize = 64;
pub const RING_LIMIT: Duration = Duration::from_secs(300);
pub const LIGHT_MODULES: u8 = 12;
pub const LIGHT_STEPS: u8 = 8;
pub const LIGHT_STEP: Duration = Duration::from_millis(200);
pub const COMMANDS: &str = "timers, dismiss";
const COUNTDOWN: Duration = Duration::from_secs(900);
const MAX_GONE: usize = 64;
const GAP: Duration = Duration::from_millis(3500);
const RETRY: Duration = Duration::from_millis(250);
const INSIST: Duration = Duration::from_secs(30);
const REFRESH: Duration = Duration::from_secs(60);
const CUE_LIFE: Duration = Duration::from_secs(8);
const ACK_LIFE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    Ack,
    Started,
    Finished(u32),
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Started {
    pub id: u64,
    pub length: Duration,
}

pub trait Chimer: Send + Sync {
    fn chime(&self, sound: Sound, insist: bool) -> Result<Started, String>;
    fn silence(&self, id: u64);
}

pub type Busy = Box<dyn Fn() -> bool + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Started,
    Updated,
    Cancelled,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub kind: Kind,
    pub id: String,
    pub name: String,
    pub total: u32,
    pub left: u32,
    pub active: bool,
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_BYTES && !id.contains(char::is_control)
}

pub fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect()
}

pub fn button_entity(key: u32) -> Vec<u8> {
    Message::default()
        .string(1, BUTTON_OBJECT_ID)
        .fixed32(2, key)
        .string(3, "Dismiss ringing timers and alarms")
        .string(5, "mdi:timer-off-outline")
        .into_bytes()
}

pub fn decode_press(payload: &[u8]) -> Result<(u32, u64), FrameError> {
    let (mut key, mut device) = (0, 0);
    for field in Fields::new(payload) {
        match field? {
            (1, Value::Fixed32(value)) => key = value,
            (2, Value::Varint(value)) => device = value,
            (1..=2, _) => return Err(FrameError::WireType),
            _ => {}
        }
    }
    Ok((key, device))
}

pub fn decode(payload: &[u8]) -> Result<Result<Event, &'static str>, FrameError> {
    let (mut id, mut name): (&[u8], &[u8]) = (&[], &[]);
    let mut numbers = [0u64; 7];
    for field in Fields::new(payload) {
        match field? {
            (2, Value::Bytes(bytes)) => id = bytes,
            (3, Value::Bytes(bytes)) => name = bytes,
            (field @ (1 | 4 | 5 | 6), Value::Varint(value)) => numbers[field as usize] = value,
            (1..=6, _) => return Err(FrameError::WireType),
            _ => {}
        }
    }
    let kind = match numbers[1] {
        0 => Kind::Started,
        1 => Kind::Updated,
        2 => Kind::Cancelled,
        3 => Kind::Finished,
        _ => return Ok(Err("the event type is unknown")),
    };
    let (Ok(total), Ok(left)) = (u32::try_from(numbers[4]), u32::try_from(numbers[5])) else {
        return Ok(Err("the duration is out of range"));
    };
    let Some(id) = std::str::from_utf8(id).ok().filter(|id| valid_id(id)) else {
        return Ok(Err("the identifier is not valid"));
    };
    Ok(Ok(Event {
        kind,
        id: id.to_string(),
        name: clean_name(&String::from_utf8_lossy(name)),
        total,
        left,
        active: numbers[6] != 0,
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
    Running(Instant),
    Paused(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Timer {
    id: String,
    name: String,
    total: u32,
    clock: Clock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ringing {
    id: String,
    name: String,
    since: Instant,
    until: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Light {
    #[default]
    None,
    Countdown(u8),
    Ringing(u8),
}

#[cfg(any(
    feature = "simulated-peripherals",
    all(feature = "panel-ring", opendot_ul9)
))]
impl Light {
    pub fn scene(self) -> opendot_peripherals::scene::Voice {
        use opendot_peripherals::scene::Voice;
        match self {
            Self::None => Voice::Idle,
            Self::Countdown(modules) => Voice::Countdown(modules),
            Self::Ringing(step) => Voice::Ringing(step),
        }
    }
}

fn ringing_light(since: Instant, now: Instant) -> Light {
    let steps = now.saturating_duration_since(since).as_millis() / LIGHT_STEP.as_millis();
    Light::Ringing((steps % u128::from(LIGHT_STEPS)) as u8)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ticked {
    pub rang: usize,
    pub expired: usize,
}

pub struct Book {
    limit: Duration,
    timers: Vec<Timer>,
    ringing: Vec<Ringing>,
    gone: VecDeque<String>,
    revision: u64,
}

impl Book {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            timers: Vec::new(),
            ringing: Vec::new(),
            gone: VecDeque::new(),
            revision: 0,
        }
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let running = self
            .timers
            .iter()
            .filter(|timer| matches!(timer.clock, Clock::Running(_)))
            .count();
        (running, self.timers.len() - running, self.ringing.len())
    }

    pub fn is_ringing(&self) -> bool {
        !self.ringing.is_empty()
    }

    fn forget(&mut self, id: String) {
        self.gone.retain(|gone| *gone != id);
        self.gone.push_back(id);
        if self.gone.len() > MAX_GONE {
            self.gone.pop_front();
        }
    }

    fn take(&mut self, id: &str) -> Option<Timer> {
        let index = self.timers.iter().position(|timer| timer.id == id)?;
        Some(self.timers.remove(index))
    }

    fn silence(&mut self, id: &str) -> bool {
        let before = self.ringing.len();
        self.ringing.retain(|ringing| ringing.id != id);
        self.ringing.len() != before
    }

    fn ring(&mut self, id: String, name: String, now: Instant, span: Duration) {
        self.silence(&id);
        if self.ringing.len() >= MAX_RINGING {
            let oldest = self.ringing.remove(0);
            self.forget(oldest.id);
        }
        self.ringing.push(Ringing {
            id,
            name,
            since: now,
            until: now + span,
        });
    }

    fn put(&mut self, event: Event, now: Instant) -> Result<(), &'static str> {
        let left = Duration::from_secs(event.left.into());
        let clock = if event.active {
            Clock::Running(
                now.checked_add(left)
                    .ok_or("the duration is out of range")?,
            )
        } else {
            Clock::Paused(left)
        };
        let timer = Timer {
            id: event.id,
            name: event.name,
            total: event.total.max(event.left),
            clock,
        };
        let known = self.timers.iter().position(|known| known.id == timer.id);
        match known {
            Some(index) => self.timers[index] = timer,
            None if self.timers.len() >= MAX_TIMERS => return Err("too many timers"),
            None => {
                self.silence(&timer.id);
                self.gone.retain(|gone| *gone != timer.id);
                self.timers.push(timer);
            }
        }
        self.revision += 1;
        Ok(())
    }

    pub fn apply(&mut self, event: Event, now: Instant) -> Result<Option<Sound>, &'static str> {
        match event.kind {
            Kind::Started => {
                self.put(event, now)?;
                Ok(Some(Sound::Started))
            }
            Kind::Updated => {
                let known = self.timers.iter().any(|timer| timer.id == event.id);
                let over = self.gone.contains(&event.id)
                    || self.ringing.iter().any(|ringing| ringing.id == event.id);
                if !known && over && event.left == 0 {
                    return Ok(None);
                }
                self.put(event, now)?;
                Ok(None)
            }
            Kind::Cancelled => {
                let counting = self.take(&event.id).is_some();
                if counting || self.silence(&event.id) {
                    self.forget(event.id);
                    self.revision += 1;
                }
                Ok(counting.then_some(Sound::Cancelled))
            }
            Kind::Finished => {
                let known = self.take(&event.id).is_some();
                let rings = self.ringing.iter().any(|ringing| ringing.id == event.id);
                if rings || (!known && self.gone.contains(&event.id)) {
                    return Ok(None);
                }
                self.ring(event.id, event.name, now, self.limit);
                self.revision += 1;
                Ok(None)
            }
        }
    }

    pub fn tick(&mut self, now: Instant) -> Ticked {
        let mut ticked = Ticked::default();
        while let Some(index) = self
            .timers
            .iter()
            .position(|timer| matches!(timer.clock, Clock::Running(deadline) if deadline <= now))
        {
            let timer = self.timers.remove(index);
            self.ring(timer.id, timer.name, now, self.limit);
            ticked.rang += 1;
        }
        while let Some(index) = self.ringing.iter().position(|ringing| ringing.until <= now) {
            let ringing = self.ringing.remove(index);
            self.forget(ringing.id);
            ticked.expired += 1;
        }
        if ticked != Ticked::default() {
            self.revision += 1;
        }
        ticked
    }

    pub fn dismiss(&mut self) -> usize {
        let ringing = std::mem::take(&mut self.ringing);
        self.dismissed(ringing)
    }

    pub fn dismiss_before(&mut self, instant: Instant) -> usize {
        let (old, newer) = std::mem::take(&mut self.ringing)
            .into_iter()
            .partition(|ringing| ringing.since < instant);
        self.ringing = newer;
        self.dismissed(old)
    }

    fn dismissed(&mut self, ringing: Vec<Ringing>) -> usize {
        let count = ringing.len();
        for ringing in ringing {
            self.forget(ringing.id);
        }
        if count > 0 {
            self.revision += 1;
        }
        count
    }

    fn ringing_since(&self) -> Option<Instant> {
        self.ringing.iter().map(|ringing| ringing.since).min()
    }

    pub fn next(&self) -> Option<Instant> {
        let deadlines = self.timers.iter().filter_map(|timer| match timer.clock {
            Clock::Running(deadline) => Some(deadline),
            Clock::Paused(_) => None,
        });
        deadlines
            .chain(self.ringing.iter().map(|ringing| ringing.until))
            .min()
    }

    pub fn light(&self, now: Instant) -> Light {
        if let Some(since) = self.ringing_since() {
            return ringing_light(since, now);
        }
        let nearest = self
            .timers
            .iter()
            .filter_map(|timer| match timer.clock {
                Clock::Running(deadline) => Some((deadline, timer.total)),
                Clock::Paused(_) => None,
            })
            .min();
        let Some((deadline, total)) = nearest else {
            return Light::None;
        };
        let left = deadline.saturating_duration_since(now);
        if left > COUNTDOWN {
            return Light::None;
        }
        let scale = Duration::from_secs(total.into())
            .min(COUNTDOWN)
            .as_millis()
            .max(1);
        let modules = (left.as_millis() * u128::from(LIGHT_MODULES)).div_ceil(scale);
        Light::Countdown(modules.clamp(1, u128::from(LIGHT_MODULES)) as u8)
    }

    pub fn snapshot(&self, now: Instant) -> Snapshot {
        let millis = |span: Duration| u64::try_from(span.as_millis()).unwrap_or(u64::MAX);
        Snapshot {
            timers: self
                .timers
                .iter()
                .map(|timer| Saved {
                    id: timer.id.clone(),
                    name: timer.name.clone(),
                    total_seconds: timer.total,
                    remaining_ms: millis(match timer.clock {
                        Clock::Running(deadline) => deadline.saturating_duration_since(now),
                        Clock::Paused(left) => left,
                    }),
                    active: matches!(timer.clock, Clock::Running(_)),
                })
                .collect(),
            ringing: self
                .ringing
                .iter()
                .map(|ringing| Rang {
                    id: ringing.id.clone(),
                    name: ringing.name.clone(),
                    left_ms: millis(ringing.until.saturating_duration_since(now)),
                })
                .collect(),
        }
    }

    pub fn restore(limit: Duration, saved: Snapshot, elapsed: Duration, now: Instant) -> Self {
        let mut book = Self::new(limit);
        book.revision = u64::from(!saved.timers.is_empty() || !saved.ringing.is_empty());
        for rang in saved.ringing {
            let left = Duration::from_millis(rang.left_ms).min(limit);
            match left.checked_sub(elapsed).filter(|left| !left.is_zero()) {
                Some(left) => book.ring(rang.id, rang.name, now, left),
                None => book.forget(rang.id),
            }
        }
        for timer in saved.timers {
            let left = Duration::from_millis(timer.remaining_ms);
            let clock = if !timer.active {
                Clock::Paused(left)
            } else if let Some(left) = left.checked_sub(elapsed) {
                let Some(deadline) = now.checked_add(left) else {
                    continue;
                };
                Clock::Running(deadline)
            } else {
                let late = elapsed.saturating_sub(left);
                match limit.checked_sub(late).filter(|left| !left.is_zero()) {
                    Some(left) => book.ring(timer.id, timer.name, now, left),
                    None => book.forget(timer.id),
                }
                continue;
            };
            book.timers.push(Timer {
                id: timer.id,
                name: timer.name,
                total: timer.total_seconds,
                clock,
            });
        }
        book
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dismissal {
    #[cfg_attr(
        not(any(
            feature = "simulated-peripherals",
            feature = "simulated-voice-input",
            all(feature = "ul9-button", opendot_ul9)
        )),
        allow(dead_code)
    )]
    Action,
    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    WakeWord,
    Console,
    #[cfg_attr(
        not(any(
            feature = "simulated-voice-input",
            all(feature = "satellite", opendot_ul9)
        )),
        allow(dead_code)
    )]
    StopWord,
    #[cfg_attr(not(test), allow(dead_code))]
    TopTap,
    Button,
}

impl Dismissal {
    fn name(self) -> &'static str {
        match self {
            Self::Action => "the Action button",
            Self::WakeWord => "the wake word",
            Self::Console => "a command",
            Self::StopWord => "the Stop word",
            Self::TopTap => "a tap on top",
            Self::Button => "the button in Home Assistant",
        }
    }

    fn needs_notice(self) -> bool {
        matches!(
            self,
            Self::Action | Self::WakeWord | Self::StopWord | Self::TopTap
        )
    }

    fn acknowledged(self) -> bool {
        self != Self::Button
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Melody {
    since: Instant,
    pass: u32,
    next: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cue {
    sound: Sound,
    next: Instant,
    until: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Call {
    sound: Sound,
    insist: bool,
    turn: u64,
}

struct Alarms {
    book: alarms::Book,
    saved: u64,
    refresh: Option<Instant>,
    newest: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stale;

pub type Answer = Box<dyn FnOnce(Result<(), &'static str>) + Send>;

struct State {
    book: Book,
    alarms: Option<Alarms>,
    saved: u64,
    open: bool,
    melody: Option<Melody>,
    cue: Option<Cue>,
    chiming: Option<u64>,
    turn: u64,
    refused: bool,
    refresh: Option<Instant>,
    closed: bool,
    done: bool,
}

impl State {
    fn is_ringing(&self) -> bool {
        self.book.is_ringing() || self.alarms.as_ref().is_some_and(|a| a.book.is_ringing())
    }

    fn light(&self, now: Instant) -> Light {
        let alarm = self.alarms.as_ref().and_then(|a| a.book.ringing_since());
        match alarm.into_iter().chain(self.book.ringing_since()).min() {
            Some(since) => ringing_light(since, now),
            None => self.book.light(now),
        }
    }

    fn cue(&mut self, sound: Sound, life: Duration, now: Instant) {
        if self.open && !self.is_ringing() {
            self.cue = Some(Cue {
                sound,
                next: now,
                until: now + life,
            });
        }
    }

    fn mute(&mut self) -> Option<u64> {
        self.turn += 1;
        self.melody = None;
        self.cue = None;
        self.refused = false;
        self.chiming.take()
    }

    fn advance(&mut self, now: Instant) -> (Ticked, alarms::Ticked) {
        let ticked = self.book.tick(now);
        let alarms = self.alarms.as_mut().map(|a| a.book.tick(now));
        if !self.is_ringing() {
            if self.melody.take().is_some() {
                self.refused = false;
            }
        } else if self.open && self.melody.is_none() {
            self.cue = None;
            self.refused = false;
            self.melody = Some(Melody {
                since: now,
                pass: 0,
                next: now,
            });
        }
        if self.cue.is_some_and(|cue| cue.until <= now) {
            self.cue = None;
            self.refused = false;
        }
        (ticked, alarms.unwrap_or_default())
    }

    fn wanted(&self, now: Instant) -> Option<Call> {
        let (sound, insist) = match (&self.melody, &self.cue) {
            (Some(melody), _) if melody.next <= now => (
                Sound::Finished(melody.pass),
                now.saturating_duration_since(melody.since) >= INSIST,
            ),
            (None, Some(cue)) if cue.next <= now => (cue.sound, false),
            _ => return None,
        };
        Some(Call {
            sound,
            insist,
            turn: self.turn,
        })
    }

    fn first_refusal(&mut self, call: Call) -> bool {
        self.turn == call.turn && !std::mem::replace(&mut self.refused, true)
    }

    fn sounded(&mut self, call: Call, started: Option<Started>, now: Instant) -> Option<u64> {
        if self.turn != call.turn {
            return started.map(|started| started.id);
        }
        match (call.sound, started) {
            (Sound::Finished(pass), Some(started)) => {
                if let Some(melody) = &mut self.melody {
                    melody.pass = pass.saturating_add(1);
                    melody.next = now + started.length + GAP;
                    melody.since = melody.next;
                }
            }
            (Sound::Finished(_), None) => {
                if let Some(melody) = &mut self.melody {
                    melody.next = now + RETRY;
                }
            }
            (_, Some(_)) => self.cue = None,
            (_, None) => {
                if let Some(cue) = &mut self.cue {
                    cue.next = now + RETRY;
                }
            }
        }
        if let Some(started) = started {
            self.chiming = Some(started.id);
        }
        None
    }

    fn next(&self, sounds: bool) -> Option<Instant> {
        let melody = self.melody.as_ref().map(|melody| melody.next);
        let cue = self.cue.as_ref().map(|cue| cue.next);
        let sound = melody.or(cue).filter(|_| sounds);
        let alarm = self.alarms.as_ref();
        let times = [
            self.book.next(),
            sound,
            self.refresh,
            alarm.and_then(|a| a.book.next()),
            alarm.and_then(|a| a.refresh),
        ];
        times.into_iter().flatten().min()
    }
}

pub struct Parts {
    pub chimer: Option<Arc<dyn Chimer>>,
    pub busy: Busy,
    pub store: Option<Store>,
    pub limit: Duration,
}

pub struct Timers {
    state: Mutex<State>,
    changed: Condvar,
    chimer: Option<Arc<dyn Chimer>>,
    busy: Busy,
    store: Option<Store>,
    alarm_store: OnceLock<alarms::Store>,
}

impl Timers {
    pub fn start(parts: Parts) -> Result<Arc<Self>, String> {
        let book = parts.store.as_ref().and_then(Store::load).map(|(saved, age)| {
            let before = saved.timers.len() + saved.ringing.len();
            let known = age.elapsed.unwrap_or_default();
            let book = Book::restore(parts.limit, saved, known, age.at);
            let (running, paused, ringing) = book.counts();
            let missed = before.saturating_sub(running + paused + ringing);
            eprintln!(
                "timers: restored {running} running, {paused} paused and {ringing} ringing timers, {missed} ended too long ago"
            );
            if age.elapsed.is_none() && running + ringing > 0 {
                eprintln!("timers: no clock tells how long the device was off, the timers may end late");
            }
            book
        });
        let timers = Arc::new(Self {
            state: Mutex::new(State {
                book: book.unwrap_or_else(|| Book::new(parts.limit)),
                alarms: None,
                saved: 0,
                open: false,
                melody: None,
                cue: None,
                chiming: None,
                turn: 0,
                refused: false,
                refresh: None,
                closed: false,
                done: false,
            }),
            changed: Condvar::new(),
            chimer: parts.chimer,
            busy: parts.busy,
            store: parts.store,
            alarm_store: OnceLock::new(),
        });
        let worker = Arc::clone(&timers);
        thread::Builder::new()
            .name("timers".into())
            .spawn(move || worker.run())
            .map_err(|e| format!("cannot start the timer thread: {e}"))?;
        Ok(timers)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn enable_alarms(&self, store: Option<alarms::Store>, limit: Duration) {
        let loaded = store.as_ref().and_then(alarms::Store::load);
        let restored = loaded.is_some();
        let book = match loaded {
            Some((saved, age)) => {
                let known = age.elapsed.unwrap_or_default();
                let (book, ticked) = alarms::Book::restore(limit, saved, known, age.at);
                let (armed, ringing) = book.counts();
                eprintln!(
                    "alarms: restored {armed} armed and {ringing} ringing alarms, {} ended too long ago",
                    ticked.dropped
                );
                if age.elapsed.is_none() && armed > 0 {
                    eprintln!(
                        "alarms: no clock tells how long the device was off, the alarms may ring late until the next sync"
                    );
                }
                book
            }
            None => alarms::Book::new(limit),
        };
        let mut state = self.lock();
        if let Some(store) = store {
            let _ = self.alarm_store.set(store);
        }
        state.alarms = Some(Alarms {
            saved: if restored { 0 } else { book.revision() },
            book,
            refresh: None,
            newest: 0,
        });
        drop(state);
        self.changed.notify_all();
    }

    #[cfg(test)]
    pub fn has_alarms(&self) -> bool {
        self.lock().alarms.is_some()
    }

    pub fn alarm(
        &self,
        client: u64,
        call: alarms::Call,
        answer: Option<Answer>,
    ) -> Result<(), Stale> {
        let now = Instant::now();
        let stamp = Stamp::now();
        let refuse = |answer: Option<Answer>, reason| {
            if let Some(answer) = answer {
                answer(Err(reason));
            }
            Ok(())
        };
        let mut state = self.lock();
        if state.closed {
            drop(state);
            return refuse(answer, "the device is stopping");
        }
        let Some(alarms) = state.alarms.as_mut() else {
            drop(state);
            return refuse(answer, "alarms are off");
        };
        if client < alarms.newest {
            return Err(Stale);
        }
        let full = self
            .alarm_store
            .get()
            .is_some_and(|store| store.keeper.full());
        if answer.is_some() && full {
            drop(state);
            eprintln!(
                "alarms: {} refused, too many calls wait for the disk",
                call.verb()
            );
            return refuse(answer, "too many calls wait for the disk");
        }
        let ticked = match alarms.book.apply(&call, now) {
            Ok(ticked) => ticked,
            Err(reason) => {
                drop(state);
                eprintln!("alarms: {} refused, {reason}", call.verb());
                return refuse(answer, reason);
            }
        };
        alarms.newest = client;
        let (armed, ringing) = alarms.book.counts();
        let unsaved = if call.clears() {
            "cleared, not saved"
        } else {
            "armed, not saved"
        };
        let done = answer.map(|answer| -> Done {
            Box::new(move |saved| {
                answer(if saved { Ok(()) } else { Err(unsaved) });
            })
        });
        let ready = match self.alarm_store.get() {
            Some(store) => {
                let revision = alarms.book.revision();
                let text = alarms.book.encode(&stamp, now);
                alarms.saved = revision;
                match store.keeper.put_then(text, revision, done) {
                    Ok(()) => {
                        alarms.refresh = (armed + ringing > 0).then(|| now + REFRESH);
                        None
                    }
                    Err(done) => done,
                }
            }
            None => done,
        };
        drop(state);
        self.changed.notify_all();
        if ticked.rang > 0 {
            eprintln!("alarms: {} ring at a sync", ticked.rang);
        }
        if ticked.dropped > 0 {
            eprintln!("alarms: {} dropped as too old", ticked.dropped);
        }
        eprintln!("alarms: {}; {armed} armed, {ringing} ringing", call.verb());
        if let Some(done) = ready {
            done(true);
        }
        Ok(())
    }

    fn run(&self) {
        let mut state = self.lock();
        while !state.closed {
            let now = Instant::now();
            let (ticked, alarms) = state.advance(now);
            if ticked.rang > 0 {
                eprintln!("timers: {} finished", ticked.rang);
            }
            if ticked.expired > 0 {
                eprintln!("timers: {} rang unattended to the limit", ticked.expired);
            }
            if alarms.rang > 0 {
                eprintln!("alarms: {} ring", alarms.rang);
            }
            if alarms.expired > 0 {
                eprintln!("alarms: {} rang unattended to the limit", alarms.expired);
            }
            self.save(&mut state, now, false);
            self.save_alarms(&mut state, now, false);
            let wanted = state.wanted(now).filter(|_| self.chimer.is_some());
            if let Some(call) = wanted {
                drop(state);
                let started = self.sound(call);
                state = self.lock();
                let first = started.is_err() && state.first_refusal(call);
                if started.is_ok() {
                    state.refused = false;
                }
                let stale = state.sounded(call, started.as_ref().ok().copied(), Instant::now());
                if first || stale.is_some() {
                    drop(state);
                    if let (true, Err(reason)) = (first, &started) {
                        eprintln!("timers: a sound waits, {reason}");
                    }
                    self.hush(stale);
                    state = self.lock();
                }
                continue;
            }
            state = match state.next(self.chimer.is_some()) {
                Some(next) => {
                    let wait = next.saturating_duration_since(now);
                    self.changed
                        .wait_timeout(state, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
        self.save(&mut state, Instant::now(), true);
        self.save_alarms(&mut state, Instant::now(), true);
        state.done = true;
        self.changed.notify_all();
    }

    fn sound(&self, call: Call) -> Result<Started, String> {
        let chimer = self.chimer.as_ref().ok_or("there is no output")?;
        if !call.insist && (self.busy)() {
            return Err("Assist is active".into());
        }
        chimer.chime(call.sound, call.insist)
    }

    fn save(&self, state: &mut State, now: Instant, last: bool) {
        let Some(store) = &self.store else {
            return;
        };
        let changed = state.saved != state.book.revision;
        let due = state.refresh.is_some_and(|at| last || at <= now);
        if !changed && !due {
            return;
        }
        let snapshot = state.book.snapshot(now);
        if changed {
            store.put(&snapshot);
        } else {
            store.refresh(&snapshot);
        }
        state.saved = state.book.revision;
        state.refresh = (state.book.counts().0 > 0).then(|| now + REFRESH);
    }

    fn save_alarms(&self, state: &mut State, now: Instant, last: bool) {
        let (Some(store), Some(alarms)) = (self.alarm_store.get(), state.alarms.as_mut()) else {
            return;
        };
        let revision = alarms.book.revision();
        let changed = alarms.saved != revision;
        let due = alarms.refresh.is_some_and(|at| last || at <= now);
        if !changed && !due {
            return;
        }
        if changed || !store.keeper.failing() {
            let text = alarms.book.encode(&Stamp::now(), now);
            store.keeper.put(text, revision);
        }
        alarms.saved = revision;
        let (armed, ringing) = alarms.book.counts();
        alarms.refresh = (armed + ringing > 0).then(|| now + REFRESH);
    }

    fn hush(&self, id: Option<u64>) {
        if let (Some(chimer), Some(id)) = (&self.chimer, id) {
            chimer.silence(id);
        }
    }

    pub fn receive(&self, event: Event) {
        let kind = event.kind;
        let now = Instant::now();
        let mut state = self.lock();
        if state.closed {
            return;
        }
        let rang = state.is_ringing();
        let outcome = state.book.apply(event, now);
        let silent = rang && !state.is_ringing();
        let hushed = if silent { state.mute() } else { None };
        if let Ok(Some(sound)) = outcome {
            state.cue(sound, CUE_LIFE, now);
        }
        let (running, paused, ringing) = state.book.counts();
        drop(state);
        self.changed.notify_all();
        self.hush(hushed);
        let verb = match kind {
            Kind::Started => "started",
            Kind::Updated => "updated",
            Kind::Cancelled => "cancelled",
            Kind::Finished => "finished",
        };
        match outcome {
            Ok(_) => {
                eprintln!("timers: {verb}; {running} running, {paused} paused, {ringing} ringing");
            }
            Err(reason) => eprintln!("timers: refused, {reason}"),
        }
    }

    pub fn gate(&self, open: bool) {
        let mut state = self.lock();
        if state.open == open {
            return;
        }
        state.open = open;
        let hushed = if open { None } else { state.mute() };
        drop(state);
        self.changed.notify_all();
        self.hush(hushed);
    }

    pub fn dismiss(&self, by: Dismissal) -> bool {
        self.dismiss_if(by, None, &|| true)
    }

    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    pub fn dismiss_while(&self, by: Dismissal, still: &dyn Fn() -> bool) -> bool {
        self.dismiss_if(by, None, still)
    }

    pub fn dismiss_before(
        &self,
        by: Dismissal,
        instant: Instant,
        still: &dyn Fn() -> bool,
    ) -> bool {
        self.dismiss_if(by, Some(instant), still)
    }

    fn dismiss_if(&self, by: Dismissal, before: Option<Instant>, still: &dyn Fn() -> bool) -> bool {
        let mut state = self.lock();
        if state.closed || (by.needs_notice() && !state.open) || !still() {
            return false;
        }
        let timers = match before {
            Some(instant) => state.book.dismiss_before(instant),
            None => state.book.dismiss(),
        };
        let alarms = state.alarms.as_mut().map_or(0, |a| a.book.dismiss(before));
        if timers + alarms == 0 {
            return false;
        }
        let now = Instant::now();
        if alarms > 0 {
            self.save_alarms(&mut state, now, false);
        }
        let mut hushed = None;
        if !state.is_ringing() {
            hushed = state.mute();
            if by.acknowledged() {
                state.cue(Sound::Ack, ACK_LIFE, now);
            }
        }
        drop(state);
        self.changed.notify_all();
        self.hush(hushed);
        if timers > 0 {
            eprintln!("timers: {timers} dismissed by {}", by.name());
        }
        if alarms > 0 {
            eprintln!("alarms: {alarms} dismissed by {}", by.name());
        }
        true
    }

    pub fn light(&self, now: Instant) -> Light {
        let state = self.lock();
        if state.open && !state.closed {
            state.light(now)
        } else {
            Light::None
        }
    }

    pub fn describe(&self) -> String {
        let light = self.light(Instant::now());
        let state = self.lock();
        let (running, paused, ringing) = state.book.counts();
        let alarms = state.alarms.as_ref().map(|a| a.book.counts());
        drop(state);
        let light = match light {
            Light::None => "no light".to_string(),
            Light::Countdown(modules) => format!("countdown {modules} of {LIGHT_MODULES}"),
            Light::Ringing(_) => "ringing light".to_string(),
        };
        let alarms = alarms.map_or_else(String::new, |(armed, ringing)| {
            format!("; alarms: {armed} armed, {ringing} ringing")
        });
        format!("{running} running, {paused} paused, {ringing} ringing, {light}{alarms}")
    }

    pub fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        let hushed = state.mute();
        drop(state);
        self.changed.notify_all();
        self.hush(hushed);
    }

    pub fn wait_closed(&self, deadline: Instant) -> bool {
        let limit = deadline.saturating_duration_since(Instant::now());
        let (state, _) = self
            .changed
            .wait_timeout_while(self.lock(), limit, |state| !state.done)
            .unwrap_or_else(PoisonError::into_inner);
        let done = state.done;
        drop(state);
        let timers = self
            .store
            .as_ref()
            .is_none_or(|store| store.close(deadline));
        let alarms = self
            .alarm_store
            .get()
            .is_none_or(|store| store.keeper.close(deadline));
        done && timers && alarms
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::proto::Message;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    const LIMIT: Duration = RING_LIMIT;

    pub(crate) fn message(
        kind: u64,
        id: &str,
        name: &str,
        total: u64,
        left: u64,
        on: bool,
    ) -> Vec<u8> {
        Message::default()
            .uint(1, kind)
            .string(2, id)
            .string(3, name)
            .uint(4, total)
            .uint(5, left)
            .bool(6, on)
            .into_bytes()
    }

    fn event(kind: Kind, id: &str, left: u32) -> Event {
        Event {
            kind,
            id: id.into(),
            name: String::new(),
            total: left,
            left,
            active: matches!(kind, Kind::Started | Kind::Updated),
        }
    }

    fn paused(id: &str, total: u32, left: u32) -> Event {
        Event {
            total,
            active: false,
            ..event(Kind::Updated, id, left)
        }
    }

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    struct Random(u64);

    impl Random {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (z ^ (z >> 31)) % below
        }
    }

    #[test]
    fn an_event_is_decoded_and_its_text_is_bounded() {
        let long = format!("tea\n{}", "é".repeat(100));
        let decoded = decode(&message(1, "01J", &long, 300, 299, true))
            .unwrap()
            .unwrap();
        assert_eq!(decoded.kind, Kind::Updated);
        assert_eq!(decoded.id, "01J");
        assert_eq!(decoded.name.chars().count(), MAX_NAME_CHARS);
        assert!(decoded.name.starts_with("teaé"));
        assert_eq!((decoded.total, decoded.left), (300, 299));
        assert!(decoded.active);
        let bare = decode(&Message::default().string(2, "a").into_bytes());
        assert_eq!(bare.unwrap().unwrap().kind, Kind::Started);
        let newer = [message(3, "a", "", 1, 0, false), vec![0x78, 5]].concat();
        assert_eq!(decode(&newer).unwrap().unwrap().kind, Kind::Finished);
    }

    #[test]
    fn a_bad_event_is_refused_without_a_panic() {
        let refused = [
            message(4, "a", "", 1, 1, true),
            message(0, "", "", 1, 1, true),
            message(0, "a\n", "", 1, 1, true),
            message(0, &"a".repeat(MAX_ID_BYTES + 1), "", 1, 1, true),
            message(0, "a", "", 1 << 32, 1, true),
            message(0, "a", "", 1, u64::MAX, true),
            Message::default().bytes(2, &[0xff]).into_bytes(),
            Vec::new(),
        ];
        for payload in refused {
            assert!(decode(&payload).unwrap().is_err(), "{payload:?}");
        }
        assert!(decode(&[0x0a, 1, b'a']).is_err());
        assert!(decode(&[0x10, 1]).is_err());
        assert!(decode(&[0x12, 200, b'a']).is_err());
        let mut random = Random(7);
        for _ in 0..20_000 {
            let mut payload = message(random.next(5), "abc", "tea", 60, 30, true);
            for _ in 0..=random.next(4) {
                let at = random.next(payload.len() as u64) as usize;
                payload[at] = random.next(256) as u8;
            }
            payload.truncate(random.next(payload.len() as u64 + 1) as usize);
            if let Ok(Ok(event)) = decode(&payload) {
                assert!(valid_id(&event.id));
                assert_eq!(clean_name(&event.name), event.name);
            }
        }
    }

    #[test]
    fn overlapping_timers_ring_in_their_own_time() {
        let now = Instant::now();
        let mut book = Book::new(LIMIT);
        for (id, left) in [("a", 30), ("b", 10), ("c", 20), ("d", 10)] {
            let sound = book.apply(event(Kind::Started, id, left), now);
            assert_eq!(sound, Ok(Some(Sound::Started)));
        }
        assert_eq!(book.next(), Some(now + secs(10)));
        assert_eq!(book.tick(now + Duration::from_millis(9_999)).rang, 0);
        assert_eq!(book.tick(now + secs(10)).rang, 2);
        assert_eq!(book.counts(), (2, 0, 2));
        assert_eq!(book.tick(now + secs(20)).rang, 1);
        assert_eq!(book.dismiss(), 3);
        assert_eq!(book.dismiss(), 0);
        assert_eq!(book.tick(now + secs(30)).rang, 1);
        assert_eq!(book.counts(), (0, 0, 1));
    }

    #[test]
    fn a_pause_holds_the_time_and_a_cancel_removes_the_timer() {
        let now = Instant::now();
        let mut book = Book::new(LIMIT);
        book.apply(event(Kind::Started, "a", 60), now).unwrap();
        book.apply(event(Kind::Started, "b", 60), now).unwrap();
        book.apply(paused("a", 60, 45), now + secs(15)).unwrap();
        assert_eq!(book.counts(), (1, 1, 0));
        assert_eq!(book.tick(now + secs(3600)).rang, 1);
        assert_eq!(book.counts(), (0, 1, 1));
        assert_eq!(book.dismiss(), 1);
        let resumed = Event {
            total: 60,
            ..event(Kind::Updated, "a", 45)
        };
        let later = now + secs(4000);
        assert_eq!(book.apply(resumed, later), Ok(None));
        assert_eq!(book.next(), Some(later + secs(45)));
        let cancelled = book.apply(event(Kind::Cancelled, "a", 0), later);
        assert_eq!(cancelled, Ok(Some(Sound::Cancelled)));
        let again = book.apply(event(Kind::Cancelled, "a", 0), later);
        assert_eq!(again, Ok(None));
        assert_eq!(book.counts().0 + book.counts().1, 0);
    }

    #[test]
    fn home_assistant_and_the_device_ring_a_timer_once_between_them() {
        let now = Instant::now();
        let mut book = Book::new(LIMIT);
        book.apply(event(Kind::Started, "a", 5), now).unwrap();
        assert_eq!(book.tick(now + secs(5)).rang, 1);
        let light = book.light(now + secs(6));
        book.apply(event(Kind::Finished, "a", 0), now + secs(6))
            .unwrap();
        assert_eq!(book.counts(), (0, 0, 1));
        assert_eq!(book.light(now + secs(6)), light);
        assert_eq!(book.dismiss(), 1);
        book.apply(event(Kind::Finished, "a", 0), now + secs(7))
            .unwrap();
        book.apply(paused("a", 5, 0), now + secs(7)).unwrap();
        assert_eq!(book.counts(), (0, 0, 0));
        book.apply(event(Kind::Started, "b", 5), now).unwrap();
        book.apply(event(Kind::Finished, "b", 0), now + secs(4))
            .unwrap();
        assert_eq!(book.tick(now + secs(5)).rang, 0);
        assert_eq!(book.counts(), (0, 0, 1));
        book.apply(event(Kind::Finished, "unknown", 0), now)
            .unwrap();
        assert_eq!(book.counts(), (0, 0, 2));
    }

    #[test]
    fn time_added_to_a_finished_timer_revives_it() {
        let now = Instant::now();
        let mut book = Book::new(LIMIT);
        book.apply(event(Kind::Started, "a", 5), now).unwrap();
        book.tick(now + secs(5));
        book.apply(event(Kind::Updated, "a", 60), now + secs(6))
            .unwrap();
        assert_eq!(book.counts(), (1, 0, 0));
        assert_eq!(book.tick(now + secs(66)).rang, 1);
        book.dismiss();
        book.apply(event(Kind::Updated, "a", 60), now + secs(70))
            .unwrap();
        assert_eq!(book.tick(now + secs(130)).rang, 1);
    }

    #[test]
    fn an_unattended_timer_stops_ringing_at_the_limit() {
        let now = Instant::now();
        let mut book = Book::new(LIMIT);
        book.apply(event(Kind::Started, "a", 1), now).unwrap();
        book.apply(event(Kind::Started, "b", 101), now).unwrap();
        book.tick(now + secs(1));
        book.tick(now + secs(101));
        assert_eq!(book.next(), Some(now + secs(1) + LIMIT));
        let first = book.tick(now + secs(1) + LIMIT);
        assert_eq!((first.expired, book.is_ringing()), (1, true));
        let second = book.tick(now + secs(101) + LIMIT);
        assert_eq!((second.expired, book.is_ringing()), (1, false));
        assert_eq!(book.next(), None);
        book.apply(event(Kind::Finished, "a", 0), now + secs(900))
            .unwrap();
        assert!(!book.is_ringing());
    }

    #[test]
    fn a_zero_timer_and_the_longest_timer_are_accepted() {
        let now = Instant::now();
        let mut book = Book::new(LIMIT);
        book.apply(event(Kind::Started, "a", 0), now).unwrap();
        book.apply(event(Kind::Started, "b", u32::MAX), now)
            .unwrap();
        assert_eq!(book.tick(now).rang, 1);
        assert_eq!(book.next(), Some(now + LIMIT));
        book.dismiss();
        assert_eq!(book.next(), Some(now + secs(u32::MAX.into())));
        assert_eq!(book.light(now), Light::None);
    }

    #[test]
    fn a_late_look_finds_every_timer_that_ended_meanwhile() {
        let now = Instant::now();
        let mut steps = Book::new(LIMIT);
        let mut jump = Book::new(LIMIT);
        for book in [&mut steps, &mut jump] {
            for (id, left) in [("a", 3), ("b", 77), ("c", 500)] {
                book.apply(event(Kind::Started, id, left), now).unwrap();
            }
        }
        let mut at = now;
        while at < now + secs(100) {
            steps.tick(at);
            at += Duration::from_millis(37);
        }
        steps.tick(now + secs(100));
        jump.tick(now + secs(100));
        assert_eq!(steps.counts(), (1, 0, 2));
        assert_eq!(jump.counts(), steps.counts());
        assert_eq!(steps.timers, jump.timers);
        assert!(matches!(steps.light(now + secs(100)), Light::Ringing(_)));
        steps.dismiss();
        jump.dismiss();
        assert_eq!(steps.next(), Some(now + secs(500)));
        assert_eq!(jump.next(), steps.next());
    }

    #[test]
    fn random_events_keep_the_book_consistent() {
        for seed in 0..60 {
            let mut random = Random(seed);
            let mut now = Instant::now();
            let mut book = Book::new(LIMIT);
            for _ in 0..600 {
                now += Duration::from_millis(random.next(40_000));
                let id = format!("t{}", random.next(80));
                let left = random.next(1200) as u32;
                match random.next(8) {
                    0..=2 => {
                        let full = book.timers.len() >= MAX_TIMERS;
                        let known = book.timers.iter().any(|timer| timer.id == id);
                        let started = book.apply(event(Kind::Started, &id, left), now);
                        assert_eq!(started.is_err(), full && !known);
                    }
                    3 => {
                        let _ = book.apply(event(Kind::Updated, &id, left), now);
                    }
                    4 => {
                        let _ = book.apply(paused(&id, 1200, left), now);
                    }
                    5 => {
                        book.apply(event(Kind::Cancelled, &id, 0), now).unwrap();
                        assert!(book.timers.iter().all(|timer| timer.id != id));
                        assert!(book.ringing.iter().all(|ringing| ringing.id != id));
                    }
                    6 => {
                        book.apply(event(Kind::Finished, &id, 0), now).unwrap();
                        assert!(book.timers.iter().all(|timer| timer.id != id));
                    }
                    _ => {
                        if random.next(4) == 0 {
                            book.dismiss();
                            assert!(!book.is_ringing());
                        }
                    }
                }
                let revision = book.revision;
                let ticked = book.tick(now);
                assert_eq!(book.revision != revision, ticked != Ticked::default());
                assert_eq!(book.tick(now), Ticked::default());
                assert!(book.next().is_none_or(|next| next > now));
                assert!(book.timers.len() <= MAX_TIMERS);
                assert!(book.ringing.len() <= MAX_RINGING);
                assert!(book.gone.len() <= MAX_GONE);
                let mut ids: Vec<&str> = book.timers.iter().map(|t| t.id.as_str()).collect();
                ids.extend(book.ringing.iter().map(|r| r.id.as_str()));
                let count = ids.len();
                ids.sort_unstable();
                ids.dedup();
                assert_eq!(ids.len(), count);
                match book.light(now) {
                    Light::Ringing(step) => assert!(book.is_ringing() && step < LIGHT_STEPS),
                    Light::Countdown(left) => assert!((1..=LIGHT_MODULES).contains(&left)),
                    Light::None => assert!(!book.is_ringing()),
                }
                let saved = book.snapshot(now);
                let back = Book::restore(LIMIT, saved.clone(), Duration::ZERO, now);
                assert_eq!(back.snapshot(now), saved);
            }
        }
    }

    #[test]
    fn the_countdown_light_only_falls_and_the_nearest_timer_wins() {
        let now = Instant::now();
        let mut book = Book::new(LIMIT);
        book.apply(event(Kind::Started, "a", 60), now).unwrap();
        book.apply(event(Kind::Started, "long", 7200), now).unwrap();
        let mut last = LIGHT_MODULES;
        for ms in 0..60_000 {
            let at = now + Duration::from_millis(ms);
            let Light::Countdown(left) = book.light(at) else {
                panic!("no countdown at {ms} ms");
            };
            assert!(left <= last && last - left <= 1);
            assert_eq!(book.light(at), Light::Countdown(left));
            last = left;
        }
        assert_eq!(last, 1);
        book.tick(now + secs(60));
        assert_eq!(book.light(now + secs(60)), Light::Ringing(0));
        book.dismiss();
        assert_eq!(book.light(now + secs(6299)), Light::None);
        assert_eq!(
            book.light(now + secs(6300)),
            Light::Countdown(LIGHT_MODULES)
        );
        book.apply(paused("long", 7200, 30), now).unwrap();
        assert_eq!(book.light(now), Light::None);
    }

    #[test]
    fn a_restart_takes_the_time_off_the_running_timers_only() {
        let now = Instant::now();
        let mut book = Book::new(LIMIT);
        book.apply(event(Kind::Started, "runs", 1000), now).unwrap();
        book.apply(event(Kind::Started, "late", 50), now).unwrap();
        book.apply(event(Kind::Started, "gone", 1), now).unwrap();
        book.apply(paused("held", 90, 40), now).unwrap();
        let saved = book.snapshot(now);
        let mut back = Book::restore(LIMIT, saved.clone(), secs(301), now);
        assert_eq!(back.counts(), (1, 1, 1));
        assert_eq!(back.next(), Some(now + secs(49)));
        back.apply(event(Kind::Finished, "gone", 0), now).unwrap();
        assert_eq!(back.counts(), (1, 1, 1));
        let resting = back.snapshot(now);
        assert_eq!(resting.timers[0].remaining_ms, 699_000);
        assert_eq!(resting.timers[1].remaining_ms, 40_000);
        let mut same = Book::restore(LIMIT, saved, Duration::ZERO, now);
        assert_eq!(same.counts(), (3, 1, 0));
        same.tick(now + secs(1));
        let ringing = same.snapshot(now + secs(101));
        assert_eq!(ringing.ringing[0].left_ms, 200_000);
        let back = Book::restore(LIMIT, ringing.clone(), secs(150), now);
        assert_eq!(back.next(), Some(now + secs(50)));
        let back = Book::restore(LIMIT, ringing, secs(200), now);
        assert_eq!(back.counts().2, 1);
        assert_eq!(back.ringing[0].id, "late");
    }

    #[derive(Default)]
    pub(crate) struct FakeChimer {
        pub(crate) calls: Mutex<Vec<(Sound, bool)>>,
        pub(crate) silenced: Mutex<Vec<u64>>,
        refuse: AtomicBool,
        next: AtomicU64,
    }

    impl Chimer for FakeChimer {
        fn chime(&self, sound: Sound, insist: bool) -> Result<Started, String> {
            if self.refuse.load(Ordering::SeqCst) {
                return Err("scripted".into());
            }
            self.calls.lock().unwrap().push((sound, insist));
            Ok(Started {
                id: self.next.fetch_add(1, Ordering::SeqCst) + 1,
                length: Duration::from_millis(10),
            })
        }

        fn silence(&self, id: u64) {
            self.silenced.lock().unwrap().push(id);
        }
    }

    impl FakeChimer {
        pub(crate) fn sounds(&self) -> Vec<Sound> {
            let calls = self.calls.lock().unwrap();
            calls.iter().map(|(sound, _)| *sound).collect()
        }
    }

    pub(crate) fn wait(what: &str, until: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !until() {
            assert!(Instant::now() < deadline, "waited too long for {what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn service(limit: Duration) -> (Arc<Timers>, Arc<FakeChimer>) {
        let chimer = Arc::new(FakeChimer::default());
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&chimer) as Arc<dyn Chimer>),
            busy: Box::new(|| false),
            store: None,
            limit,
        })
        .unwrap();
        (timers, chimer)
    }

    #[test]
    fn a_call_that_changes_nothing_neither_writes_nor_postpones_the_checkpoint() {
        use std::os::unix::fs::MetadataExt;
        let directory = crate::timer_state::tests::Directory::new();
        let file = directory.0.join("alarms.json");
        let (timers, _) = service(LIMIT);
        timers.enable_alarms(
            Some(alarms::Store::open(file.clone()).unwrap()),
            alarms::LIMIT,
        );
        let now = 1_800_000_000;
        let call = |call| {
            let (sender, receiver) = std::sync::mpsc::channel();
            let answer: Answer = Box::new(move |result| sender.send(result).unwrap());
            timers.alarm(1, call, Some(answer)).unwrap();
            receiver
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
        };
        let checkpoint = || timers.lock().alarms.as_ref().unwrap().refresh.unwrap();
        call(alarms::Call::Set {
            id: "a".into(),
            due: now + 1000,
            now,
            name: String::new(),
        });
        let (first, written) = (checkpoint(), std::fs::metadata(&file).unwrap().ino());
        thread::sleep(Duration::from_millis(20));
        call(alarms::Call::Time { now });
        timers.alarm(1, alarms::Call::Time { now }, None).unwrap();
        assert_eq!(checkpoint(), first);
        assert_eq!(std::fs::metadata(&file).unwrap().ino(), written);
        timers.close();
    }

    fn ringing(timers: &Timers) -> usize {
        timers.lock().book.counts().2
    }

    fn end(timers: &Timers) {
        timers.close();
        assert!(timers.wait_closed(Instant::now() + secs(5)));
    }

    #[test]
    fn a_timer_chirps_rings_and_is_dismissed_with_one_acknowledgement() {
        let (timers, chimer) = service(LIMIT);
        timers.gate(true);
        timers.receive(event(Kind::Started, "a", 1));
        wait("the chirp", || chimer.sounds() == [Sound::Started]);
        assert!(!timers.dismiss(Dismissal::Action));
        wait("the melody", || chimer.sounds().len() == 2);
        assert_eq!(chimer.sounds()[1], Sound::Finished(0));
        assert!(matches!(timers.light(Instant::now()), Light::Ringing(_)));
        assert!(timers.dismiss(Dismissal::Action));
        assert_eq!(*chimer.silenced.lock().unwrap(), [2]);
        wait("the acknowledgement", || chimer.sounds().len() == 3);
        assert_eq!(chimer.sounds()[2], Sound::Ack);
        assert_eq!(timers.light(Instant::now()), Light::None);
        assert!(!timers.dismiss(Dismissal::Console));
        timers.receive(event(Kind::Finished, "a", 0));
        assert_eq!(ringing(&timers), 0);
        end(&timers);
    }

    #[test]
    fn a_cancel_has_its_tone_and_ends_a_ringing_timer_without_one() {
        let (timers, chimer) = service(LIMIT);
        timers.gate(true);
        timers.receive(event(Kind::Started, "a", 100));
        wait("the chirp", || chimer.sounds().len() == 1);
        timers.receive(event(Kind::Cancelled, "a", 0));
        wait("the tone", || chimer.sounds().len() == 2);
        assert_eq!(chimer.sounds()[1], Sound::Cancelled);
        timers.receive(event(Kind::Finished, "b", 0));
        wait("the melody", || chimer.sounds().len() == 3);
        timers.receive(event(Kind::Cancelled, "b", 0));
        assert_eq!(*chimer.silenced.lock().unwrap(), [3]);
        assert_eq!(timers.light(Instant::now()), Light::None);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(chimer.sounds().len(), 3);
        end(&timers);
    }

    #[test]
    fn an_unattended_service_goes_quiet_by_itself() {
        let (timers, chimer) = service(Duration::from_millis(200));
        timers.gate(true);
        timers.receive(event(Kind::Finished, "a", 0));
        wait("the melody", || !chimer.sounds().is_empty());
        wait("the limit", || ringing(&timers) == 0);
        wait("the silence", || {
            timers.light(Instant::now()) == Light::None && timers.lock().melody.is_none()
        });
        assert_eq!(chimer.sounds(), [Sound::Finished(0)]);
        end(&timers);
    }

    #[test]
    fn a_closed_gate_keeps_the_alarm_silent_dark_and_pending() {
        let (timers, chimer) = service(LIMIT);
        timers.receive(event(Kind::Started, "b", 500));
        timers.receive(event(Kind::Finished, "a", 0));
        thread::sleep(Duration::from_millis(50));
        assert!(chimer.sounds().is_empty());
        assert_eq!(timers.light(Instant::now()), Light::None);
        assert!(!timers.dismiss(Dismissal::Action));
        assert!(!timers.dismiss(Dismissal::WakeWord));
        assert_eq!(ringing(&timers), 1);
        timers.gate(true);
        wait("the melody", || chimer.sounds() == [Sound::Finished(0)]);
        wait("the note", || timers.lock().chiming.is_some());
        timers.gate(false);
        assert_eq!(*chimer.silenced.lock().unwrap(), [1]);
        assert_eq!(timers.light(Instant::now()), Light::None);
        assert!(timers.dismiss(Dismissal::Console));
        timers.gate(true);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(chimer.sounds().len(), 1);
        end(&timers);
    }

    #[test]
    fn only_what_rang_before_the_instant_is_dismissed() {
        let (timers, chimer) = service(LIMIT);
        timers.gate(true);
        timers.receive(event(Kind::Finished, "a", 0));
        wait("the melody", || chimer.sounds().len() == 1);
        thread::sleep(Duration::from_millis(5));
        let between = Instant::now();
        thread::sleep(Duration::from_millis(5));
        timers.receive(event(Kind::Finished, "b", 0));
        assert_eq!(ringing(&timers), 2);
        assert!(timers.dismiss_before(Dismissal::StopWord, between, &|| true));
        assert_eq!(ringing(&timers), 1);
        assert!(matches!(timers.light(Instant::now()), Light::Ringing(_)));
        assert!(!timers.dismiss_before(Dismissal::TopTap, between, &|| true));
        let refused = || {
            assert!(timers.state.try_lock().is_err());
            false
        };
        assert!(!timers.dismiss_before(Dismissal::StopWord, Instant::now(), &refused));
        assert!(!chimer.sounds().contains(&Sound::Ack));
        assert!(timers.dismiss_before(Dismissal::StopWord, Instant::now(), &|| true));
        wait("the acknowledgement", || {
            chimer.sounds().contains(&Sound::Ack)
        });
        assert_eq!(ringing(&timers), 0);
        end(&timers);
    }

    #[test]
    fn nothing_that_started_ringing_later_is_dismissed() {
        let (timers, _chimer) = service(LIMIT);
        timers.gate(true);
        timers.receive(event(Kind::Started, "c", 500));
        let spoken = Instant::now();
        thread::sleep(Duration::from_millis(5));
        timers.receive(event(Kind::Finished, "a", 0));
        assert!(!timers.dismiss_before(Dismissal::StopWord, spoken, &|| true));
        assert_eq!(ringing(&timers), 1);
        assert_eq!(timers.lock().book.counts().0, 1);
        timers.gate(false);
        assert!(!timers.dismiss_before(Dismissal::StopWord, Instant::now(), &|| true));
        end(&timers);
    }

    #[test]
    fn a_refused_melody_is_retried() {
        let (timers, chimer) = service(LIMIT);
        chimer.refuse.store(true, Ordering::SeqCst);
        timers.gate(true);
        timers.receive(event(Kind::Finished, "a", 0));
        wait("the refusal", || timers.lock().refused);
        chimer.refuse.store(false, Ordering::SeqCst);
        wait("the melody", || chimer.sounds() == [Sound::Finished(0)]);
        end(&timers);
    }

    fn state(now: Instant) -> State {
        let mut state = State {
            book: Book::new(LIMIT),
            alarms: None,
            saved: 0,
            open: true,
            melody: None,
            cue: None,
            chiming: None,
            turn: 0,
            refused: false,
            refresh: None,
            closed: false,
            done: false,
        };
        state
            .book
            .apply(event(Kind::Finished, "a", 0), now)
            .unwrap();
        state.advance(now);
        state
    }

    #[test]
    fn the_melody_escalates_waits_and_insists_in_the_end() {
        let now = Instant::now();
        let mut calm = state(now);
        let first = calm.wanted(now).unwrap();
        assert_eq!((first.sound, first.insist), (Sound::Finished(0), false));
        let started = Started {
            id: 1,
            length: secs(3),
        };
        assert_eq!(calm.sounded(first, Some(started), now), None);
        assert_eq!(calm.wanted(now + secs(6)), None);
        let second = calm.wanted(now + secs(3) + GAP).unwrap();
        assert_eq!(second.sound, Sound::Finished(1));
        let mut blocked = state(now);
        let mut at = now;
        let mut calls = 0;
        while at < now + INSIST {
            if let Some(call) = blocked.wanted(at) {
                assert!(!call.insist);
                blocked.sounded(call, None, at);
                calls += 1;
            }
            at += Duration::from_millis(50);
        }
        assert_eq!(calls, 120);
        let call = blocked.wanted(now + INSIST).unwrap();
        assert_eq!((call.sound, call.insist), (Sound::Finished(0), true));
    }

    #[test]
    fn a_refusal_is_reported_once_per_waiting_sound() {
        let now = Instant::now();
        let mut state = state(now);
        let call = state.wanted(now).unwrap();
        assert!(state.first_refusal(call));
        assert!(!state.first_refusal(call));
        state.advance(now + LIMIT);
        assert!(state.melody.is_none());
        assert!(!state.refused);
        state.cue(Sound::Started, CUE_LIFE, now + LIMIT);
        let call = state.wanted(now + LIMIT).unwrap();
        state.mute();
        assert!(!state.first_refusal(call));
        assert!(!state.refused);
    }

    #[test]
    fn speech_in_a_pause_of_the_melody_gets_its_time_before_the_alarm_insists() {
        let now = Instant::now();
        let mut state = state(now);
        let length = secs(3);
        let mut at = now;
        for id in 0..9 {
            let call = state.wanted(at).unwrap();
            assert!(!call.insist);
            state.sounded(call, Some(Started { id, length }), at);
            at += length + GAP;
        }
        assert!(at > now + INSIST);
        let blocked = state.wanted(at).unwrap();
        assert!(!blocked.insist);
        state.sounded(blocked, None, at);
        assert!(!state.wanted(at + INSIST - RETRY).unwrap().insist);
        assert!(state.wanted(at + INSIST).unwrap().insist);
    }

    #[test]
    fn a_running_timer_is_saved_again_from_time_to_time() {
        let now = Instant::now();
        let mut state = state(now);
        state.book.dismiss();
        state.mute();
        assert_eq!(state.next(true), None);
        state.refresh = Some(now + REFRESH);
        assert_eq!(state.next(false), Some(now + REFRESH));
    }

    #[test]
    fn a_sound_that_starts_after_the_dismissal_is_silenced() {
        let now = Instant::now();
        let mut state = state(now);
        let call = state.wanted(now).unwrap();
        state.book.dismiss();
        assert_eq!(state.mute(), None);
        let started = Started {
            id: 9,
            length: secs(3),
        };
        assert_eq!(state.sounded(call, Some(started), now), Some(9));
        assert_eq!(state.chiming, None);
        state.advance(now);
        assert_eq!(state.wanted(now + secs(60)), None);
    }

    #[test]
    fn a_cue_that_cannot_play_in_time_is_dropped() {
        let now = Instant::now();
        let mut state = state(now);
        state.book.dismiss();
        state.mute();
        state.cue(Sound::Started, CUE_LIFE, now);
        let call = state.wanted(now).unwrap();
        state.sounded(call, None, now);
        assert_eq!(state.next(true), Some(now + RETRY));
        assert_eq!(state.next(false), None);
        state.advance(now + CUE_LIFE);
        assert_eq!(state.cue, None);
        assert_eq!(state.next(true), None);
        state.open = false;
        state.cue(Sound::Started, CUE_LIFE, now);
        assert_eq!(state.cue, None);
    }

    #[test]
    fn assist_holds_the_melody_back() {
        let chimer = Arc::new(FakeChimer::default());
        let busy = Arc::new(AtomicBool::new(true));
        let assist = Arc::clone(&busy);
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&chimer) as Arc<dyn Chimer>),
            busy: Box::new(move || assist.load(Ordering::SeqCst)),
            store: None,
            limit: LIMIT,
        })
        .unwrap();
        timers.gate(true);
        timers.receive(event(Kind::Finished, "a", 0));
        wait("the refusal", || timers.lock().refused);
        assert!(chimer.sounds().is_empty());
        busy.store(false, Ordering::SeqCst);
        wait("the melody", || chimer.sounds().len() == 1);
        end(&timers);
    }

    #[test]
    fn a_closed_service_takes_no_more_events() {
        let (timers, chimer) = service(LIMIT);
        timers.gate(true);
        end(&timers);
        timers.receive(event(Kind::Finished, "a", 0));
        assert_eq!(ringing(&timers), 0);
        assert!(!timers.dismiss(Dismissal::Console));
        assert!(chimer.sounds().is_empty());
    }

    #[test]
    fn timers_count_and_light_without_an_output() {
        let timers = Timers::start(Parts {
            chimer: None,
            busy: Box::new(|| false),
            store: None,
            limit: LIMIT,
        })
        .unwrap();
        timers.gate(true);
        timers.receive(event(Kind::Started, "a", 1));
        assert_eq!(timers.light(Instant::now()), Light::Countdown(12));
        wait("the end", || ringing(&timers) == 1);
        assert!(timers.describe().contains("1 ringing"));
        assert!(timers.dismiss(Dismissal::Console));
        end(&timers);
    }
}
