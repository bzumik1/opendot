use crate::{
    proto::{Fields, FrameError, Message, Value},
    timer_state::{Rang, Saved, Snapshot, Store},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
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
pub(crate) const INSIST: Duration = Duration::from_secs(30);
pub(crate) const ALARM_WAIT: Duration = Duration::from_secs(2);
pub(crate) const SILENCE_LIMIT: Duration = Duration::from_secs(5);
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
    pub pending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "announce"), allow(dead_code))]
pub enum Heard {
    Begun,
    Replaced,
    Interrupted,
    Ended,
}

pub type Listener = Box<dyn Fn(u64, Heard) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "announce"), allow(dead_code))]
pub enum Speech {
    None,
    Sounding,
    Silent(Duration),
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "announce"), allow(dead_code))]
pub struct Pass {
    pub due: Instant,
    pub held: Instant,
}

impl Pass {
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    pub fn overdue(&self, quiet: Duration, now: Instant) -> bool {
        now >= self.held + ALARM_WAIT
            || now >= self.due + INSIST
            || (quiet >= SILENCE_LIMIT && now >= self.due)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declined {
    pub speech: Speech,
    pub reason: String,
}

pub trait Chimer: Send + Sync {
    fn hold(&self, _revision: u64) -> Option<Instant> {
        None
    }
    fn chime(&self, sound: Sound, insist: bool, busy: bool) -> Result<Started, Declined>;
    fn silence(&self, id: u64);
    fn arm(&self, _revision: u64, _pass: Option<Pass>) {}
    fn listen(&self, _listener: Listener) {}
}

pub type Command = Box<dyn Fn(&dyn Chimer, u64) -> (bool, Option<Instant>) + Send + Sync>;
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
    end: Instant,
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

    fn ring(&mut self, id: String, name: String, now: Instant, end: Instant, span: Duration) {
        self.silence(&id);
        if self.ringing.len() >= MAX_RINGING {
            let oldest = self.ringing.remove(0);
            self.forget(oldest.id);
        }
        self.ringing.push(Ringing {
            id,
            name,
            since: now,
            end,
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
                let taken = self.take(&event.id);
                let known = taken.is_some();
                let end = match taken.map(|timer| timer.clock) {
                    Some(Clock::Running(deadline)) => deadline.min(now),
                    _ => now,
                };
                let rings = self.ringing.iter().any(|ringing| ringing.id == event.id);
                if rings || (!known && self.gone.contains(&event.id)) {
                    return Ok(None);
                }
                self.ring(event.id, event.name, now, end, self.limit);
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
            let end = match timer.clock {
                Clock::Running(deadline) => deadline,
                Clock::Paused(_) => now,
            };
            self.ring(timer.id, timer.name, now, end, self.limit);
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
        let count = ringing.len();
        for ringing in ringing {
            self.forget(ringing.id);
        }
        if count > 0 {
            self.revision += 1;
        }
        count
    }

    fn ended(&self) -> Option<Instant> {
        self.ringing.iter().map(|ringing| ringing.end).min()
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
        if let Some(since) = self.ringing.iter().map(|ringing| ringing.since).min() {
            let steps = now.saturating_duration_since(since).as_millis() / LIGHT_STEP.as_millis();
            return Light::Ringing((steps % u128::from(LIGHT_STEPS)) as u8);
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
                Some(left) => book.ring(rang.id, rang.name, now, now, left),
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
                    Some(left) => book.ring(timer.id, timer.name, now, now, left),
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
    Button,
}

impl Dismissal {
    fn name(self) -> &'static str {
        match self {
            Self::Action => "the Action button",
            Self::WakeWord => "the wake word",
            Self::Console => "a command",
            Self::Button => "the button in Home Assistant",
        }
    }

    fn needs_notice(self) -> bool {
        matches!(self, Self::Action | Self::WakeWord)
    }

    fn acknowledged(self) -> bool {
        self != Self::Button
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Melody {
    since: Instant,
    held: Instant,
    pass: u32,
    next: Instant,
    awaiting: Option<(u64, Duration)>,
}

impl Melody {
    fn settle(&mut self, heard: Heard, length: Duration, now: Instant) {
        self.awaiting = None;
        match heard {
            Heard::Begun | Heard::Ended => {
                self.pass = self.pass.saturating_add(1);
                self.next = now + length + GAP;
                self.since = self.next;
                self.held = self.next;
            }
            Heard::Replaced => self.next = now,
            Heard::Interrupted => {
                self.held = now;
                self.next = now;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cue {
    sound: Sound,
    next: Instant,
    until: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Call {
    revision: u64,
    sound: Sound,
    insist: bool,
    turn: u64,
}

struct State {
    book: Book,
    saved: u64,
    open: bool,
    opened: Instant,
    melody: Option<Melody>,
    cue: Option<Cue>,
    chiming: Option<u64>,
    early: Option<(u64, Heard)>,
    turn: u64,
    refused: bool,
    armed: Option<Pass>,
    revision: u64,
    refresh: Option<Instant>,
    closed: bool,
    done: bool,
}

impl State {
    fn cue(&mut self, sound: Sound, life: Duration, now: Instant) {
        if self.open && !self.book.is_ringing() {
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

    fn advance(&mut self, now: Instant) -> Ticked {
        let ticked = self.book.tick(now);
        if !self.book.is_ringing() {
            if self.melody.take().is_some() {
                self.refused = false;
            }
        } else if self.open && self.melody.is_none() {
            self.cue = None;
            self.refused = false;
            let since = self.book.ended().unwrap_or(now).max(self.opened);
            self.melody = Some(Melody {
                since,
                held: since,
                pass: 0,
                next: now,
                awaiting: None,
            });
        }
        if self.cue.is_some_and(|cue| cue.until <= now) {
            self.cue = None;
            self.refused = false;
        }
        ticked
    }

    fn wanted(&self, now: Instant) -> Option<Call> {
        let (sound, due) = match (&self.melody, &self.cue) {
            (Some(melody), _) if melody.awaiting.is_none() && melody.next <= now => (
                Sound::Finished(melody.pass),
                now.saturating_duration_since(melody.since),
            ),
            (None, Some(cue)) if cue.next <= now => (cue.sound, Duration::ZERO),
            _ => return None,
        };
        Some(Call {
            revision: self.revision,
            sound,
            insist: due >= INSIST,
            turn: self.turn,
        })
    }

    fn rearm(&mut self) -> Option<(u64, Option<Pass>)> {
        let pass = self.melody.map(|melody| Pass {
            due: melody.since,
            held: melody.held,
        });
        if pass == self.armed {
            return None;
        }
        self.armed = pass;
        self.revision += 1;
        Some((self.revision, pass))
    }

    fn first_refusal(&mut self, call: Call) -> bool {
        self.turn == call.turn && !std::mem::replace(&mut self.refused, true)
    }

    fn sounded(
        &mut self,
        call: Call,
        started: Option<Started>,
        saw: Speech,
        held: Option<Instant>,
        now: Instant,
    ) -> Option<u64> {
        if self.turn != call.turn {
            return started.map(|started| started.id);
        }
        match (call.sound, started) {
            (Sound::Finished(_), Some(started)) => {
                if let Some(melody) = &mut self.melody {
                    let early = self.early.take_if(|early| early.0 == started.id);
                    let heard = early
                        .map(|(_, heard)| heard)
                        .or((!started.pending).then_some(Heard::Begun));
                    melody.awaiting = Some((started.id, started.length));
                    if let Some(heard) = heard {
                        melody.settle(heard, started.length, now);
                    }
                }
            }
            (Sound::Finished(_), None) => {
                if let Some(melody) = &mut self.melody {
                    if let Some(at) = held
                        && call.revision == self.revision
                    {
                        melody.held = melody.held.max(at);
                    }
                    melody.next = now + RETRY;
                    let silent = match saw {
                        Speech::Silent(quiet) => SILENCE_LIMIT.checked_sub(quiet),
                        _ => None,
                    };
                    let ends = [
                        Some(melody.held + ALARM_WAIT),
                        silent.map(|left| now + left),
                    ];
                    for end in ends.into_iter().flatten().filter(|end| *end > now) {
                        melody.next = melody.next.min(end);
                    }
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

    fn heard(&mut self, id: u64, heard: Heard, now: Instant) {
        let awaiting = self
            .melody
            .as_mut()
            .and_then(|melody| Some((melody.awaiting?, melody)));
        match awaiting {
            Some(((awaited, length), melody)) if awaited == id => melody.settle(heard, length, now),
            _ if self.early.is_none_or(|(seen, _)| seen < id) => self.early = Some((id, heard)),
            _ => {}
        }
    }

    fn next(&self, sounds: bool) -> Option<Instant> {
        let waiting = self
            .melody
            .as_ref()
            .filter(|melody| melody.awaiting.is_none());
        let melody = waiting.map(|melody| melody.next);
        let cue = self.cue.as_ref().map(|cue| cue.next);
        let sound = melody.or(cue).filter(|_| sounds);
        let times = [self.book.next(), sound, self.refresh];
        times.into_iter().flatten().min()
    }
}

pub struct Parts {
    pub chimer: Option<Arc<dyn Chimer>>,
    pub busy: Busy,
    pub command: Command,
    pub store: Option<Store>,
    pub limit: Duration,
}

pub struct Timers {
    state: Mutex<State>,
    changed: Condvar,
    chimer: Option<Arc<dyn Chimer>>,
    busy: Busy,
    command: Command,
    store: Option<Store>,
}

impl Timers {
    pub fn start(parts: Parts) -> Result<Arc<Self>, String> {
        let now = Instant::now();
        let book = parts.store.as_ref().and_then(Store::load).map(|(saved, elapsed)| {
            let before = saved.timers.len() + saved.ringing.len();
            let known = elapsed.unwrap_or_default();
            let book = Book::restore(parts.limit, saved, known, now);
            let (running, paused, ringing) = book.counts();
            let missed = before.saturating_sub(running + paused + ringing);
            eprintln!(
                "timers: restored {running} running, {paused} paused and {ringing} ringing timers, {missed} ended too long ago"
            );
            if elapsed.is_none() && running + ringing > 0 {
                eprintln!("timers: no clock tells how long the device was off, the timers may end late");
            }
            book
        });
        let timers = Arc::new(Self {
            state: Mutex::new(State {
                book: book.unwrap_or_else(|| Book::new(parts.limit)),
                saved: 0,
                open: false,
                opened: now,
                melody: None,
                cue: None,
                chiming: None,
                early: None,
                turn: 0,
                refused: false,
                armed: None,
                revision: 0,
                refresh: None,
                closed: false,
                done: false,
            }),
            changed: Condvar::new(),
            chimer: parts.chimer,
            busy: parts.busy,
            command: parts.command,
            store: parts.store,
        });
        if let Some(chimer) = &timers.chimer {
            let listening = Arc::downgrade(&timers);
            chimer.listen(Box::new(move |id, heard| {
                if let Some(timers) = listening.upgrade() {
                    timers.heard(id, heard);
                }
            }));
        }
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

    fn run(&self) {
        let mut state = self.lock();
        while !state.closed {
            let now = Instant::now();
            let ticked = state.advance(now);
            if ticked.rang > 0 {
                eprintln!("timers: {} finished", ticked.rang);
            }
            if ticked.expired > 0 {
                eprintln!("timers: {} rang unattended to the limit", ticked.expired);
            }
            if let Some(armed) = state.rearm() {
                drop(state);
                self.arm(Some(armed));
                state = self.lock();
                continue;
            }
            self.save(&mut state, now, false);
            let wanted = state.wanted(now).filter(|_| self.chimer.is_some());
            if let Some(call) = wanted {
                drop(state);
                let (started, saw, held) = self.sound(call);
                state = self.lock();
                let first = started.is_err() && state.first_refusal(call);
                if started.is_ok() {
                    state.refused = false;
                }
                let stale = state.sounded(
                    call,
                    started.as_ref().ok().copied(),
                    saw,
                    held,
                    Instant::now(),
                );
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
        state.done = true;
        self.changed.notify_all();
    }

    fn sound(&self, call: Call) -> (Result<Started, String>, Speech, Option<Instant>) {
        let Some(chimer) = self.chimer.as_ref() else {
            return (Err("there is no output".into()), Speech::None, None);
        };
        let (occupied, observed) = match call.sound {
            Sound::Finished(_) if call.insist => (false, None),
            Sound::Finished(_) => (self.command)(chimer.as_ref(), call.revision),
            _ => ((self.busy)(), None),
        };
        match chimer.chime(call.sound, call.insist, occupied) {
            Ok(started) => (Ok(started), Speech::None, None),
            Err(Declined { speech, reason }) => {
                let held = match speech {
                    Speech::Sounding | Speech::Input => Some(Instant::now()),
                    Speech::None | Speech::Silent(_) => observed,
                };
                (Err(reason), speech, held)
            }
        }
    }

    fn arm(&self, armed: Option<(u64, Option<Pass>)>) {
        if let (Some(chimer), Some((revision, pass))) = (&self.chimer, armed) {
            chimer.arm(revision, pass);
        }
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
        let rang = state.book.is_ringing();
        let outcome = state.book.apply(event, now);
        let silent = rang && !state.book.is_ringing();
        let hushed = if silent { state.mute() } else { None };
        if let Ok(Some(sound)) = outcome {
            state.cue(sound, CUE_LIFE, now);
        }
        let (running, paused, ringing) = state.book.counts();
        let armed = state.rearm();
        drop(state);
        self.changed.notify_all();
        self.arm(armed);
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
        if open {
            state.opened = Instant::now();
        }
        let hushed = if open { None } else { state.mute() };
        let armed = state.rearm();
        drop(state);
        self.changed.notify_all();
        self.arm(armed);
        self.hush(hushed);
    }

    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    fn heard(&self, id: u64, heard: Heard) {
        let now = Instant::now();
        let mut state = self.lock();
        if state.closed {
            return;
        }
        state.heard(id, heard, now);
        let armed = state.rearm();
        drop(state);
        self.changed.notify_all();
        self.arm(armed);
    }

    pub fn dismiss(&self, by: Dismissal) -> bool {
        let mut state = self.lock();
        if state.closed || (by.needs_notice() && !state.open) {
            return false;
        }
        let count = state.book.dismiss();
        if count == 0 {
            return false;
        }
        let hushed = state.mute();
        if by.acknowledged() {
            state.cue(Sound::Ack, ACK_LIFE, Instant::now());
        }
        let armed = state.rearm();
        drop(state);
        self.changed.notify_all();
        self.arm(armed);
        self.hush(hushed);
        eprintln!("timers: {count} dismissed by {}", by.name());
        true
    }

    #[cfg(all(test, feature = "announce"))]
    pub(crate) fn pass_due(&self) -> Option<Instant> {
        self.lock().melody.map(|melody| melody.since)
    }

    pub fn light(&self, now: Instant) -> Light {
        let state = self.lock();
        if state.open && !state.closed {
            state.book.light(now)
        } else {
            Light::None
        }
    }

    pub fn describe(&self) -> String {
        let light = self.light(Instant::now());
        let (running, paused, ringing) = self.lock().book.counts();
        let light = match light {
            Light::None => "no light".to_string(),
            Light::Countdown(modules) => format!("countdown {modules} of {LIGHT_MODULES}"),
            Light::Ringing(_) => "ringing light".to_string(),
        };
        format!("{running} running, {paused} paused, {ringing} ringing, {light}")
    }

    pub fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        let hushed = state.mute();
        let armed = state.rearm();
        drop(state);
        self.changed.notify_all();
        self.arm(armed);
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
        if let Some(store) = &self.store {
            store.close(deadline);
        }
        done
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
        saw: Mutex<Option<Speech>>,
        armed: Mutex<Vec<(u64, Option<Pass>)>>,
        next: AtomicU64,
    }

    impl Chimer for FakeChimer {
        fn chime(&self, sound: Sound, insist: bool, busy: bool) -> Result<Started, Declined> {
            let saw = *self.saw.lock().unwrap();
            if busy || saw.is_some() || self.refuse.load(Ordering::SeqCst) {
                return Err(Declined {
                    speech: saw.unwrap_or(Speech::None),
                    reason: "scripted".into(),
                });
            }
            self.calls.lock().unwrap().push((sound, insist));
            Ok(Started {
                id: self.next.fetch_add(1, Ordering::SeqCst) + 1,
                length: Duration::from_millis(10),
                pending: false,
            })
        }

        fn silence(&self, id: u64) {
            self.silenced.lock().unwrap().push(id);
        }

        fn arm(&self, revision: u64, pass: Option<Pass>) {
            self.armed.lock().unwrap().push((revision, pass));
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
            command: Box::new(|_, _| (false, None)),
            store: None,
            limit,
        })
        .unwrap();
        (timers, chimer)
    }

    fn ringing(timers: &Timers) -> usize {
        timers.lock().book.counts().2
    }

    fn end(timers: &Timers) {
        timers.close();
        assert!(timers.wait_closed(Instant::now() + secs(5)));
    }

    #[derive(Default)]
    struct Deferred {
        passes: Mutex<Vec<u32>>,
        listener: Mutex<Option<Listener>>,
        at_once: Mutex<Option<Heard>>,
    }

    impl Deferred {
        fn tell(&self, id: u64, heard: Heard) {
            (self.listener.lock().unwrap().as_ref().unwrap())(id, heard);
        }

        fn passes(&self) -> Vec<u32> {
            self.passes.lock().unwrap().clone()
        }
    }

    impl Chimer for Deferred {
        fn chime(&self, sound: Sound, _: bool, _: bool) -> Result<Started, Declined> {
            let Sound::Finished(pass) = sound else {
                panic!("{sound:?}");
            };
            let id = {
                let mut passes = self.passes.lock().unwrap();
                passes.push(pass);
                passes.len() as u64
            };
            if let Some(heard) = *self.at_once.lock().unwrap() {
                self.tell(id, heard);
            }
            Ok(Started {
                id,
                length: Duration::from_millis(10),
                pending: true,
            })
        }

        fn silence(&self, _: u64) {}

        fn listen(&self, listener: Listener) {
            *self.listener.lock().unwrap() = Some(listener);
        }
    }

    fn deferred(at_once: Option<Heard>) -> (Arc<Timers>, Arc<Deferred>) {
        let chimer = Arc::new(Deferred::default());
        *chimer.at_once.lock().unwrap() = at_once;
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&chimer) as Arc<dyn Chimer>),
            busy: Box::new(|| false),
            command: Box::new(|_, _| (false, None)),
            store: None,
            limit: LIMIT,
        })
        .unwrap();
        timers.gate(true);
        timers.receive(event(Kind::Finished, "a", 0));
        wait("the melody", || chimer.passes() == [0]);
        (timers, chimer)
    }

    #[test]
    fn a_result_that_comes_before_the_melody_is_noted_is_not_lost() {
        let (timers, chimer) = deferred(Some(Heard::Begun));
        wait("the next pass", || chimer.passes().len() == 2);
        assert_eq!(chimer.passes(), [0, 1]);
        end(&timers);
    }

    #[test]
    fn an_interrupted_melody_moves_the_time_the_pass_was_held() {
        let (timers, chimer) = deferred(None);
        thread::sleep(RETRY);
        let interrupted = Instant::now();
        chimer.tell(1, Heard::Interrupted);
        wait("the retry", || chimer.passes().len() == 2);
        assert_eq!(chimer.passes(), [0, 0]);
        assert!(timers.lock().melody.unwrap().held >= interrupted);
        end(&timers);
    }

    #[test]
    fn only_the_first_result_of_the_pending_melody_is_taken() {
        let (timers, chimer) = deferred(None);
        thread::sleep(GAP + RETRY);
        assert_eq!(chimer.passes(), [0], "a second melody before a result");
        chimer.tell(0, Heard::Replaced);
        thread::sleep(2 * RETRY);
        assert_eq!(chimer.passes(), [0], "an old result was taken");
        chimer.tell(1, Heard::Replaced);
        wait("the retry", || chimer.passes().len() == 2);
        assert_eq!(chimer.passes(), [0, 0]);
        chimer.tell(2, Heard::Begun);
        chimer.tell(2, Heard::Replaced);
        wait("the next pass", || chimer.passes().len() == 3);
        assert_eq!(chimer.passes(), [0, 0, 1]);
        end(&timers);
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
            saved: 0,
            open: true,
            opened: now,
            melody: None,
            cue: None,
            chiming: None,
            early: None,
            turn: 0,
            refused: false,
            armed: None,
            revision: 0,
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
            pending: false,
        };
        assert_eq!(
            calm.sounded(first, Some(started), Speech::None, None, now),
            None
        );
        assert_eq!(calm.wanted(now + secs(6)), None);
        let second = calm.wanted(now + secs(3) + GAP).unwrap();
        assert_eq!(second.sound, Sound::Finished(1));
        let mut blocked = state(now);
        let mut at = now;
        let mut calls = 0;
        while at < now + INSIST {
            if let Some(call) = blocked.wanted(at) {
                assert!(!call.insist);
                blocked.sounded(call, None, Speech::None, None, at);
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
            state.sounded(
                call,
                Some(Started {
                    id,
                    length,
                    pending: false,
                }),
                Speech::None,
                None,
                at,
            );
            at += length + GAP;
        }
        assert!(at > now + INSIST);
        let blocked = state.wanted(at).unwrap();
        assert!(!blocked.insist);
        state.sounded(blocked, None, Speech::None, None, at);
        assert!(!state.wanted(at + INSIST - RETRY).unwrap().insist);
        assert!(state.wanted(at + INSIST).unwrap().insist);
    }

    #[cfg(feature = "announce")]
    pub(crate) fn finish_ago(timers: &Timers, age: Duration) {
        let due = Instant::now() - age;
        let mut state = timers.lock();
        state.opened = due;
        state
            .book
            .apply(event(Kind::Finished, "a", 0), due)
            .unwrap();
        timers.changed.notify_all();
    }

    fn late_first_check(now: Instant) -> State {
        let mut late = state(now);
        late.book.dismiss();
        late.mute();
        late.book.apply(event(Kind::Started, "a", 10), now).unwrap();
        late.advance(now + secs(13));
        late
    }

    pub(crate) fn late_first_pass(now: Instant) -> Pass {
        late_first_check(now).rearm().unwrap().1.unwrap()
    }

    #[test]
    fn a_late_first_check_does_not_restart_the_silent_wait() {
        let now = Instant::now();
        let pass = late_first_pass(now);
        assert!(!pass.overdue(secs(5), now + Duration::from_millis(9_999)));
        assert!(pass.overdue(secs(5), now + secs(10)));
        assert!(!pass.overdue(
            Duration::from_millis(1_900),
            now + Duration::from_millis(11_900)
        ));
        assert!(pass.overdue(
            Duration::from_millis(2_100),
            now + Duration::from_millis(12_100)
        ));
    }

    #[test]
    fn a_hold_seen_at_the_first_check_moves_the_wait_but_not_the_limit() {
        let now = Instant::now() - secs(13);
        let at = now + secs(13);
        let chimer = Arc::new(FakeChimer::default());
        let live = Arc::new(AtomicBool::new(true));
        let command = Arc::clone(&live);
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&chimer) as Arc<dyn Chimer>),
            busy: Box::new(|| false),
            command: Box::new(move |_, _| {
                let active = command.swap(false, Ordering::SeqCst);
                (active, active.then_some(at))
            }),
            store: None,
            limit: LIMIT,
        })
        .unwrap();
        for saw in [Speech::None, Speech::Input, Speech::Sounding] {
            let mut late = late_first_check(now);
            *chimer.saw.lock().unwrap() = Some(saw);
            let call = late.wanted(at).unwrap();
            let (started, seen, held) = timers.sound(call);
            assert!(!live.load(Ordering::SeqCst));
            assert_eq!((seen, held.is_some()), (saw, true));
            let at = held.unwrap();
            late.sounded(call, started.ok(), seen, held, at);
            let pass = late.rearm().unwrap().1.unwrap();
            assert_eq!(pass.held, at);
            assert!(!pass.overdue(Duration::ZERO, at + secs(1)));
            assert!(pass.overdue(Duration::ZERO, at + secs(2)));
            let last = now + secs(39);
            let call = late.wanted(last).unwrap();
            late.sounded(call, None, saw, Some(last), last);
            let pass = late.rearm().unwrap().1.unwrap();
            assert!(pass.overdue(Duration::ZERO, now + secs(40)));
        }
        end(&timers);
    }

    #[test]
    fn command_hold_uses_the_observation_time_only_on_the_original_pass() {
        let due = Instant::now();
        let observed = due + secs(3);
        let refused = observed + secs(1);
        let quiet = Speech::Silent(Duration::ZERO);
        let mut current = state(due);
        current.rearm();
        let call = current.wanted(observed).unwrap();
        current.sounded(call, None, quiet, Some(observed), refused);
        let pass = current.rearm().unwrap().1.unwrap();
        assert_eq!(pass.held, observed);
        assert!(pass.overdue(Duration::ZERO, observed + ALARM_WAIT));
        current.sounded(call, None, quiet, Some(refused), refused);
        assert_eq!(current.melody.unwrap().held, observed);
        let retry = current.wanted(refused + RETRY).unwrap();
        current.sounded(retry, None, quiet, Some(due), refused + RETRY);
        assert_eq!(current.melody.unwrap().held, observed);
        current.mute();
        current.sounded(retry, None, quiet, Some(refused), refused);
        assert!(current.melody.is_none());
    }

    #[test]
    fn the_first_pass_is_due_when_the_timer_ended() {
        let now = Instant::now();
        assert_eq!(late_first_pass(now).due, now + secs(10));
        for (received, due) in [(12, 10), (4, 4)] {
            let mut told = state(now);
            told.book.dismiss();
            told.mute();
            told.book.apply(event(Kind::Started, "a", 10), now).unwrap();
            told.book
                .apply(event(Kind::Finished, "a", 0), now + secs(received))
                .unwrap();
            told.advance(now + secs(13));
            assert_eq!(
                told.melody.map(|melody| melody.since),
                Some(now + secs(due))
            );
        }
    }

    #[test]
    fn an_unmute_is_the_earliest_time_a_pass_is_due() {
        let (timers, chimer) = service(LIMIT);
        timers.receive(event(Kind::Finished, "a", 0));
        thread::sleep(Duration::from_millis(50));
        let unmuted = Instant::now();
        timers.gate(true);
        let first = || {
            chimer
                .armed
                .lock()
                .unwrap()
                .iter()
                .find_map(|(_, pass)| *pass)
        };
        wait("a pass", || first().is_some());
        let pass = first().unwrap();
        assert!(pass.due >= unmuted);
        assert_eq!(pass.held, pass.due);
        end(&timers);
    }

    #[test]
    fn silence_does_not_make_a_pass_overdue_before_it_is_due() {
        let now = Instant::now();
        let pass = Pass {
            due: now + secs(5),
            held: now + secs(5),
        };
        assert!(!pass.overdue(secs(10), now));
        assert!(pass.overdue(secs(5), now + secs(5)));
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
            pending: false,
        };
        assert_eq!(
            state.sounded(call, Some(started), Speech::None, None, now),
            Some(9)
        );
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
        state.sounded(call, None, Speech::None, None, now);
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
    fn a_try_comes_at_the_end_of_5_s_of_silence() {
        let now = Instant::now();
        let mut state = state(now);
        let call = state.wanted(now).unwrap();
        let quiet = Speech::Silent(Duration::from_millis(4960));
        state.sounded(call, None, quiet, None, now);
        assert_eq!(state.next(true), Some(now + Duration::from_millis(40)));
    }

    #[test]
    fn a_try_that_saw_speech_that_sounds_or_an_open_input_moves_the_start_of_the_2_s() {
        let chimer = Arc::new(FakeChimer::default());
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&chimer) as Arc<dyn Chimer>),
            busy: Box::new(|| false),
            command: Box::new(|_, _| (false, None)),
            store: None,
            limit: LIMIT,
        })
        .unwrap();
        let call = Call {
            revision: 0,
            sound: Sound::Finished(0),
            insist: false,
            turn: 0,
        };
        for (saw, held) in [
            (Speech::Sounding, true),
            (Speech::Input, true),
            (Speech::Silent(Duration::ZERO), false),
            (Speech::None, false),
        ] {
            *chimer.saw.lock().unwrap() = Some(saw);
            let (_, seen, moved) = timers.sound(call);
            assert_eq!((seen, moved.is_some()), (saw, held));
        }
        end(&timers);
    }

    #[test]
    fn the_deadline_is_cleared_with_the_pass_and_each_change_is_numbered() {
        let (timers, chimer) = service(LIMIT);
        let last = || {
            let armed = chimer.armed.lock().unwrap();
            armed.iter().max_by_key(|(revision, _)| *revision).copied()
        };
        let due = |what: &str| {
            wait(what, || last().is_some_and(|(_, pass)| pass.is_some()));
        };
        let cleared = |what: &str| {
            wait(what, || last().is_some_and(|(_, pass)| pass.is_none()));
        };
        *chimer.saw.lock().unwrap() = Some(Speech::Silent(Duration::ZERO));
        timers.gate(true);
        timers.receive(event(Kind::Finished, "a", 0));
        due("a pass");
        timers.gate(false);
        cleared("a mute");
        timers.gate(true);
        due("a pass after the mute");
        assert!(timers.dismiss(Dismissal::Console));
        cleared("a dismissal");
        timers.receive(event(Kind::Finished, "b", 0));
        due("a pass of the next timer");
        timers.receive(event(Kind::Cancelled, "b", 0));
        cleared("a cancel");
        timers.receive(event(Kind::Finished, "c", 0));
        due("a pass before a melody");
        *chimer.saw.lock().unwrap() = None;
        wait("the pass after the melody", || {
            last().is_some_and(|(_, pass)| pass.is_some_and(|pass| pass.due > Instant::now()))
        });
        *chimer.saw.lock().unwrap() = Some(Speech::Silent(Duration::ZERO));
        due("the next pass");
        end(&timers);
        cleared("a close");
        let armed = chimer.armed.lock().unwrap();
        let mut numbers: Vec<_> = armed.iter().map(|(revision, _)| *revision).collect();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), armed.len());
    }

    #[test]
    fn assist_holds_the_melody_back() {
        let chimer = Arc::new(FakeChimer::default());
        let busy = Arc::new(AtomicBool::new(true));
        let assist = Arc::clone(&busy);
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&chimer) as Arc<dyn Chimer>),
            busy: Box::new(|| false),
            command: Box::new(move |_, _| (assist.load(Ordering::SeqCst), None)),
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
            command: Box::new(|_, _| (false, None)),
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
