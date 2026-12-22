use crate::{
    proto::{Fields, FrameError, Value},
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
        let count = ringing.len();
        for ringing in ringing {
            self.forget(ringing.id);
        }
        if count > 0 {
            self.revision += 1;
        }
        count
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
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    MediaStop,
}

impl Dismissal {
    fn name(self) -> &'static str {
        match self {
            Self::Action => "the Action button",
            Self::WakeWord => "the wake word",
            Self::Console => "a command",
            Self::MediaStop => "a media stop",
        }
    }

    fn needs_notice(self) -> bool {
        matches!(self, Self::Action | Self::WakeWord)
    }

    fn acknowledged(self) -> bool {
        self != Self::MediaStop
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

struct State {
    book: Book,
    saved: u64,
    open: bool,
    melody: Option<Melody>,
    cue: Option<Cue>,
    chiming: Option<u64>,
    turn: u64,
    refused: bool,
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
        self.chiming.take()
    }

    fn advance(&mut self, now: Instant) -> Ticked {
        let ticked = self.book.tick(now);
        if !self.book.is_ringing() {
            self.melody = None;
        } else if self.open && self.melody.is_none() {
            self.cue = None;
            self.melody = Some(Melody {
                since: now,
                pass: 0,
                next: now,
            });
        }
        self.cue = self.cue.filter(|cue| now < cue.until);
        ticked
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

    fn sounded(&mut self, call: Call, started: Option<Started>, now: Instant) -> Option<u64> {
        if self.turn != call.turn {
            return started.map(|started| started.id);
        }
        match (call.sound, started) {
            (Sound::Finished(pass), Some(started)) => {
                if let Some(melody) = &mut self.melody {
                    melody.pass = pass.saturating_add(1);
                    melody.next = now + started.length + GAP;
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
        self.book.next().into_iter().chain(sound).min()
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
}

impl Timers {
    pub fn start(parts: Parts) -> Result<Arc<Self>, String> {
        let now = Instant::now();
        let book = parts
            .store
            .as_ref()
            .and_then(Store::load)
            .map(|(saved, elapsed)| Book::restore(parts.limit, saved, elapsed, now));
        if let Some(book) = &book {
            let (running, paused, ringing) = book.counts();
            eprintln!(
                "timers: restored {running} running, {paused} paused and {ringing} ringing timers"
            );
        }
        let timers = Arc::new(Self {
            state: Mutex::new(State {
                book: book.unwrap_or_else(|| Book::new(parts.limit)),
                saved: 0,
                open: false,
                melody: None,
                cue: None,
                chiming: None,
                turn: 0,
                refused: false,
                closed: false,
                done: false,
            }),
            changed: Condvar::new(),
            chimer: parts.chimer,
            busy: parts.busy,
            store: parts.store,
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
            self.save(&mut state, now);
            let wanted = state.wanted(now).filter(|_| self.chimer.is_some());
            if let Some(call) = wanted {
                drop(state);
                let started = self.sound(call);
                state = self.lock();
                let first = started.is_err() && !std::mem::replace(&mut state.refused, true);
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
        self.save(&mut state, Instant::now());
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

    fn save(&self, state: &mut State, now: Instant) {
        if state.saved == state.book.revision {
            return;
        }
        state.saved = state.book.revision;
        if let Some(store) = &self.store {
            store.put(&state.book.snapshot(now));
        }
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
        drop(state);
        self.changed.notify_all();
        self.hush(hushed);
        eprintln!("timers: {count} dismissed by {}", by.name());
        true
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
        if let Some(store) = &self.store {
            store.close(deadline);
        }
        done
    }
}
