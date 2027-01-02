use super::{Attenuated, Device, Player, STOPPING, Shared, State, Target, failed, output_failed};
use crate::{
    http_source::{self, Limits, MediaOrigin, Refusal},
    output::{Activity, Order, Transport},
    pcm::{Format, SAMPLE_BYTES, Sink},
    wav::{BLOCK_BYTES, DecodeError, Decoder},
};
#[cfg(feature = "announce-https")]
use std::cell::Cell;
use std::{
    collections::VecDeque,
    io::{self, Read},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, TryLockError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[path = "rejoin.rs"]
mod rejoin;

pub const MAX_PENDING: usize = 16;
const MAX_URL_BYTES: usize = 2048;
const MAX_FAILURES: u32 = 3;
const TICK: Duration = Duration::from_millis(20);
const PIECES_PER_SECOND: u32 = 50;
const FADE_OUTS_PER_SECOND: u32 = 50;
const FADE_INS_PER_SECOND: u32 = 5;
const PREROLLS_PER_SECOND: usize = 2;
const PREROLL_STEP: Duration = Duration::from_millis(10);
const BLOCKS_AHEAD: usize = 320;

type Engaged = Box<dyn Fn() -> bool + Send + Sync>;

#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pub settle: Duration,
    pub pause: Duration,
    pub hold: Duration,
    pub retry: Duration,
    pub repeat: Duration,
    pub preroll: Duration,
    pub lifetime: Duration,
    pub rejoin: Duration,
    pub listened: Duration,
    pub revive: Duration,
    pub spare: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            settle: Duration::from_millis(500),
            pause: Duration::from_secs(60 * 60),
            hold: Duration::from_secs(240),
            retry: Duration::from_secs(1),
            repeat: Duration::from_secs(1),
            preroll: Duration::from_millis(1500),
            lifetime: Duration::from_secs(24 * 60 * 60),
            rejoin: Duration::from_secs(300),
            listened: Duration::from_secs(60),
            revive: Duration::from_secs(60),
            spare: Duration::from_secs(30),
        }
    }
}

pub struct Desk {
    pub origins: Vec<MediaOrigin>,
    pub limits: Limits,
    pub pace: Pace,
    pub engaged: Engaged,
}

#[derive(Clone)]
struct Entry {
    target: Target,
    order: Order,
    repeatable: bool,
}

struct Session {
    cancel: Arc<AtomicBool>,
    queue: VecDeque<Entry>,
    paused: bool,
    failures: u32,
}

#[derive(Default)]
pub(super) struct Deck {
    session: Option<Session>,
    pub(super) sounding: bool,
    yields: bool,
    repeats: bool,
    running: bool,
}

impl Deck {
    pub(super) fn activity(&self) -> Option<Activity> {
        self.session.as_ref().map(|session| {
            if session.paused {
                Activity::Paused
            } else {
                Activity::Playing
            }
        })
    }

    pub(super) fn interrupt(&mut self) {
        self.yields |= self.sounding;
    }

    pub(super) fn end(&mut self) {
        if let Some(session) = self.session.take() {
            session.cancel.store(true, Ordering::SeqCst);
        }
    }

    fn paused(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.paused)
    }

    fn alone(&self) -> bool {
        let session = self.session.as_ref();
        !self.repeats && session.is_some_and(|session| session.queue.is_empty())
    }
}

impl Player {
    pub(super) fn cue_up(&self, url: &str, order: Order, replaces: bool) -> Result<(), String> {
        self.refuse_broken()?;
        if url.len() > MAX_URL_BYTES {
            return Err("the URL is too long".into());
        }
        let entry = self.admit_media(url, order)?;
        let mut handles = self.shared.handles();
        super::reap(&mut handles, &self.shared);
        let mut state = self.shared.lock();
        if state.closed {
            return Err(STOPPING.into());
        }
        match &mut state.deck.session {
            Some(session) if !replaces => {
                if session.queue.len() >= MAX_PENDING {
                    return Err("the queue is full".into());
                }
                session.queue.push_back(entry);
            }
            _ => {
                state.deck.end();
                state.deck.session = Some(Session {
                    cancel: Arc::default(),
                    queue: VecDeque::from([entry]),
                    paused: false,
                    failures: 0,
                });
            }
        }
        if !state.deck.running {
            let runner = Runner {
                shared: Arc::clone(&self.shared),
                desk: Arc::clone(&self.desk),
            };
            let spawned = thread::Builder::new()
                .name("media".into())
                .spawn(move || runner.run());
            let Ok(handle) = spawned else {
                state.deck.end();
                self.shared.publish(&state);
                return Err("cannot start a thread".into());
            };
            state.deck.running = true;
            handles.push(handle);
        }
        self.shared.publish(&state);
        Ok(())
    }

    fn admit_media(&self, url: &str, order: Order) -> Result<Entry, String> {
        for origin in &self.desk.origins {
            if let Ok(path) = origin.origin().admit(url) {
                return Ok(Entry {
                    target: Target {
                        origin: origin.origin().clone(),
                        path: path.to_string(),
                    },
                    order,
                    repeatable: false,
                });
            }
        }
        Ok(Entry {
            target: self.admit(url)?,
            order,
            repeatable: true,
        })
    }

    pub(super) fn steer(&self, transport: Transport) {
        let mut state = self.shared.lock();
        let deck = &mut state.deck;
        match transport {
            Transport::RepeatOne => deck.repeats = true,
            Transport::RepeatOff => deck.repeats = false,
            Transport::Play | Transport::Pause | Transport::Toggle | Transport::ClearPlaylist => {
                if let Some(session) = &mut deck.session {
                    match transport {
                        Transport::Play => session.paused = false,
                        Transport::Pause => session.paused = true,
                        Transport::Toggle => session.paused = !session.paused,
                        _ => session.queue.clear(),
                    }
                }
            }
        }
        self.shared.publish(&state);
    }
}

enum Event {
    Format(Format),
    Block(Vec<u8>),
    Gap,
    Heard(SyncSender<()>),
    Over,
    End,
    Failed(String),
}

#[derive(Clone, Default)]
struct Deadline(Arc<Mutex<Option<Instant>>>);

impl Deadline {
    fn set(&self, until: Option<Instant>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = until;
    }

    fn passed(&self, now: Instant) -> bool {
        let until = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        until.is_some_and(|until| now >= until)
    }
}

struct Feed {
    events: Option<Receiver<Event>>,
    search: Deadline,
    taken: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Feed {
    fn start(entry: &Entry, desk: &Arc<Desk>, shared: &Arc<Shared>) -> Result<Self, String> {
        let (sender, events) = mpsc::sync_channel(BLOCKS_AHEAD);
        let cancel = Arc::new(AtomicBool::new(false));
        let search = Deadline::default();
        let taken = Arc::new(AtomicU64::new(0));
        let reader = Reader {
            entry: entry.clone(),
            desk: Arc::clone(desk),
            shared: Arc::clone(shared),
            cancel: Arc::clone(&cancel),
            sender,
            search: search.clone(),
            taken: Arc::clone(&taken),
            #[cfg(feature = "announce-https")]
            kept: Cell::default(),
        };
        let thread = thread::Builder::new()
            .name("media-reader".into())
            .spawn(move || reader.run())
            .map_err(|_| "cannot start a thread")?;
        Ok(Self {
            events: Some(events),
            search,
            taken,
            cancel,
            thread: Some(thread),
        })
    }

    fn next(&self, wait: Duration) -> Option<Event> {
        let events = self.events.as_ref()?;
        match events.recv_timeout(wait) {
            Ok(event) => {
                if let Event::Block(block) = &event {
                    self.taken.fetch_add(block.len() as u64, Ordering::SeqCst);
                }
                Some(event)
            }
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                Some(Event::Failed("the stream reader stopped".into()))
            }
        }
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.events = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Reader {
    entry: Entry,
    desk: Arc<Desk>,
    shared: Arc<Shared>,
    cancel: Arc<AtomicBool>,
    sender: SyncSender<Event>,
    search: Deadline,
    taken: Arc<AtomicU64>,
    #[cfg(feature = "announce-https")]
    kept: Cell<http_source::Time>,
}

impl Reader {
    fn run(self) {
        let last = match self.read() {
            Ok(()) => Event::End,
            Err(reason) => Event::Failed(reason),
        };
        let _ = self.sender.send(last);
    }

    fn read(&self) -> Result<(), String> {
        let started = Instant::now();
        let limits = self.desk.limits;
        let late = started + limits.response;
        let mut body = self
            .time()
            .and_then(|time| self.fetch(time, limits))
            .map_err(Refusal::describe)?;
        body.within(late, Refusal::ResponseTimeout);
        let mut decoder = Decoder::open(body).map_err(failed)?;
        let format = decoder.format();
        let (mut block, mut last) = gather(&mut decoder);
        if block.is_empty() {
            return last
                .unwrap_or(Ok(()))
                .map_err(unread)
                .and(Err("no audio in the stream".into()));
        }
        let (waited, ahead) = match last {
            Some(_) => Default::default(),
            None => self.preroll(&mut decoder, format),
        };
        eprintln!(
            "media: first block {:.1} ms after the request, {:.0} ms held back for {ahead} bytes, {} Hz {} ch",
            (started.elapsed() - waited).as_secs_f64() * 1000.0,
            waited.as_secs_f64() * 1000.0,
            format.rate,
            format.channels
        );
        if self.sender.send(Event::Format(format)).is_err() {
            return Ok(());
        }
        let mut heard = 0;
        let mut place = rejoin::Place::default();
        let mut returns = rejoin::Returns::default();
        let mut opening = rejoin::Opening::default();
        loop {
            heard += block.len() as u64;
            place.add(&block);
            opening.keep(&block);
            if !block.is_empty() && self.sender.send(Event::Block(block)).is_err() {
                return Ok(());
            }
            if let Some(Err(error)) = &last
                && self.entry.repeatable
                && let Some(loss) = returns.loss(Refusal::from_io(error), format, heard, place)
            {
                drop(decoder);
                if self.sender.send(Event::Gap).is_err() {
                    return Ok(());
                }
                let back = self.rejoin(format, loss, place.position)?;
                (decoder, block, place) = (back.decoder, back.block, back.place);
                self.preroll(&mut decoder, format);
                last = None;
                continue;
            }
            if matches!(last, Some(Ok(())))
                && self.entry.repeatable
                && returns.ended(format, heard, self.desk.pace.listened)
                && self.all_heard()
                && self.shared.lock().deck.alone()
            {
                drop(decoder);
                if self.sender.send(Event::Over).is_err() {
                    return Ok(());
                }
                let Some(back) = self.revive(format, &opening)? else {
                    return Ok(());
                };
                returns.revived();
                (decoder, block, place) = (back.decoder, back.block, back.place);
                self.preroll(&mut decoder, format);
                last = None;
                continue;
            }
            if let Some(last) = last {
                return last.map_err(unread);
            }
            if started.elapsed() >= self.desk.pace.lifetime {
                eprintln!("media: the stream reached its longest playing time");
                return Ok(());
            }
            let patience = limits.stall + self.spare(format, heard);
            decoder
                .source()
                .within(Instant::now() + patience, Refusal::Stalled);
            (block, last) = gather(&mut decoder);
        }
    }

    fn spare(&self, format: Format, heard: u64) -> Duration {
        let waiting = heard.saturating_sub(self.taken.load(Ordering::SeqCst));
        let room = ((BLOCKS_AHEAD * BLOCK_BYTES) as u64).saturating_sub(waiting);
        let second = u64::from(format.rate) * format.frame_bytes() as u64;
        Duration::from_millis(waiting.min(room) * 1000 / second)
    }

    fn all_heard(&self) -> bool {
        let (sender, heard) = mpsc::sync_channel(1);
        if self.sender.send(Event::Heard(sender)).is_err() {
            return false;
        }
        loop {
            match heard.recv_timeout(TICK) {
                Err(RecvTimeoutError::Timeout) if !self.cancel.load(Ordering::SeqCst) => {}
                answer => return answer.is_ok(),
            }
        }
    }

    fn time(&self) -> Result<http_source::Time, Refusal> {
        let entry = &self.entry;
        let time = http_source::time(&entry.target.origin, &self.cancel, &entry.order)?;
        #[cfg(feature = "announce-https")]
        self.kept.set(time);
        Ok(time)
    }

    fn fetch(&self, time: http_source::Time, limits: Limits) -> Result<http_source::Body, Refusal> {
        http_source::fetch_at(
            &self.entry.target.origin,
            &self.entry.target.path,
            limits,
            None,
            Arc::clone(&self.cancel),
            time,
        )
    }

    fn preroll(
        &self,
        decoder: &mut Decoder<http_source::Body>,
        format: Format,
    ) -> (Duration, usize) {
        let started = Instant::now();
        let body = decoder.source();
        let second = format.rate as usize * format.frame_bytes();
        let wanted = (second / PREROLLS_PER_SECOND).min(body.capacity() / 2);
        loop {
            let backlog = body.backlog();
            let waited = started.elapsed();
            if backlog.bytes >= wanted
                || backlog.closed
                || waited >= self.desk.pace.preroll
                || self.cancel.load(Ordering::SeqCst)
            {
                return (waited, backlog.bytes);
            }
            thread::sleep(PREROLL_STEP);
        }
    }
}

fn unread(error: io::Error) -> String {
    failed(DecodeError::Io(error))
}

fn gather<R: Read>(decoder: &mut Decoder<R>) -> (Vec<u8>, Option<io::Result<()>>) {
    let mut block = Vec::with_capacity(BLOCK_BYTES);
    while block.len() < BLOCK_BYTES {
        match decoder.next_part(BLOCK_BYTES - block.len()) {
            Ok(Some(part)) => block.extend_from_slice(part),
            Ok(None) => return (block, Some(Ok(()))),
            Err(error) => return (block, Some(Err(error))),
        }
    }
    (block, None)
}

enum Ending {
    Finished(Duration),
    Failed(String),
    Cancelled,
    Expired,
    Broken,
}

enum Pass {
    Yielded { held: bool },
    Done(Ending),
}

struct Item {
    feed: Feed,
    format: Format,
    block: Vec<u8>,
    offset: usize,
    last: Option<Event>,
    gap: bool,
    over: bool,
    frames: u64,
    rising: Option<u64>,
}

impl Item {
    fn left(&self) -> usize {
        self.block.len() - self.offset
    }

    fn accept(&mut self, event: Event) {
        self.gap = matches!(event, Event::Gap | Event::Over);
        match event {
            Event::Format(_) | Event::Gap => {}
            Event::Heard(sender) => {
                let _ = sender.send(());
            }
            Event::Over => self.over = true,
            Event::Block(block) => {
                self.block.drain(..self.offset);
                self.offset = 0;
                self.block.extend_from_slice(&block);
            }
            Event::End | Event::Failed(_) => self.last = Some(event),
        }
    }

    fn fill(&mut self, wait: Duration) {
        if self.last.is_none()
            && let Some(event) = self.feed.next(wait)
        {
            self.accept(event);
        }
    }

    fn away(&mut self) -> bool {
        if self.gap {
            self.fill(TICK);
        }
        self.gap
    }

    fn piece(&mut self, per_second: u32) -> Vec<u8> {
        let frame = self.format.frame_bytes();
        let limit = (self.format.rate / per_second) as usize * frame;
        let taken = self.left().min(limit);
        let piece = self.block[self.offset..self.offset + taken].to_vec();
        self.offset += taken;
        self.frames += (taken / frame) as u64;
        piece
    }

    fn rise(&mut self, piece: &mut [u8]) {
        let Some(done) = self.rising else {
            return;
        };
        let total = u64::from(self.format.rate / FADE_INS_PER_SECOND);
        let frame = self.format.frame_bytes();
        shape(piece, frame, |index| (done + index + 1).min(total), total);
        let done = done + (piece.len() / frame) as u64;
        self.rising = (done < total).then_some(done);
    }

    fn fall(&mut self) -> Vec<u8> {
        let frame = self.format.frame_bytes();
        let wanted = (self.format.rate / FADE_OUTS_PER_SECOND) as usize * frame;
        let until = Instant::now() + TICK;
        while self.left() < wanted && self.last.is_none() {
            let wait = until.saturating_duration_since(Instant::now());
            self.fill(wait);
            if wait.is_zero() {
                break;
            }
        }
        let mut piece = self.piece(FADE_OUTS_PER_SECOND);
        self.rise(&mut piece);
        let total = (piece.len() / frame) as u64;
        shape(&mut piece, frame, |index| total - index - 1, total);
        piece
    }

    fn played(&self) -> Duration {
        Duration::from_secs_f64(self.frames as f64 / f64::from(self.format.rate))
    }
}

fn shape(piece: &mut [u8], frame: usize, gain: impl Fn(u64) -> u64, total: u64) {
    for (index, frame) in piece.chunks_exact_mut(frame).enumerate() {
        let gain = gain(index as u64) as i64;
        for sample in frame.as_chunks_mut::<SAMPLE_BYTES>().0 {
            let shaped = i64::from(i16::from_le_bytes(*sample)) * gain / total as i64;
            *sample = (shaped as i16).to_le_bytes();
        }
    }
}

struct Claim<'a>(&'a Shared);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.deck.sounding = false;
        state.deck.yields = false;
        self.0.changed.notify_all();
    }
}

struct Again {
    entry: Entry,
    cancel: Arc<AtomicBool>,
    due: Instant,
}

struct Runner {
    shared: Arc<Shared>,
    desk: Arc<Desk>,
}

impl Drop for Runner {
    fn drop(&mut self) {
        if thread::panicking() {
            self.shared.fail_output();
            let mut state = self.shared.lock();
            state.deck.end();
            state.deck.sounding = false;
            state.deck.running = false;
            self.shared.publish(&state);
        }
    }
}

impl Runner {
    fn run(self) {
        let mut again: Option<Again> = None;
        while let Some((entry, cancel)) = self.next(again.take()) {
            let started = Instant::now();
            let ending = self.item(&entry, &cancel);
            let mut state = self.shared.lock();
            if cancel.load(Ordering::SeqCst) {
                if !matches!(ending, Ending::Expired | Ending::Broken) {
                    eprintln!("media: ended (stopped)");
                }
                continue;
            }
            match ending {
                Ending::Finished(played) => {
                    eprintln!(
                        "media: ended (finished) after {:.2} s",
                        played.as_secs_f64()
                    );
                    if let Some(session) = &mut state.deck.session {
                        session.failures = 0;
                    }
                    if state.deck.repeats && entry.repeatable && played >= self.desk.pace.repeat {
                        again = Some(Again {
                            entry,
                            cancel,
                            due: started + self.desk.pace.repeat,
                        });
                    }
                }
                Ending::Failed(reason) => {
                    eprintln!("media: ended (failed: {reason})");
                    self.failed(state, &cancel);
                }
                Ending::Broken => {
                    state.deck.end();
                    self.shared.publish(&state);
                }
                Ending::Cancelled | Ending::Expired => {}
            }
        }
    }

    fn failed(&self, mut state: MutexGuard<'_, State>, cancel: &AtomicBool) {
        let Some(session) = &mut state.deck.session else {
            return;
        };
        session.failures += 1;
        if session.failures >= MAX_FAILURES && !session.queue.is_empty() {
            eprintln!("media: {MAX_FAILURES} items failed in a row, the queue is dropped");
            session.queue.clear();
        }
        if session.queue.is_empty() {
            return;
        }
        let due = Instant::now() + self.desk.pace.retry;
        while !cancel.load(Ordering::SeqCst) {
            let left = due.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            state = self.shared.wait(state, left);
        }
    }

    fn next(&self, again: Option<Again>) -> Option<(Entry, Arc<AtomicBool>)> {
        let mut state = self.shared.lock();
        if let Some(again) = again {
            while state.deck.repeats && !again.cancel.load(Ordering::SeqCst) {
                let left = again.due.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Some((again.entry, again.cancel));
                }
                state = self.shared.wait(state, left);
            }
        }
        if let Some(session) = &mut state.deck.session
            && let Some(entry) = session.queue.pop_front()
        {
            return Some((entry, Arc::clone(&session.cancel)));
        }
        state.deck.end();
        state.deck.running = false;
        self.shared.publish(&state);
        None
    }

    fn turn(
        &self,
        cancel: &AtomicBool,
        mut item: Option<&mut Item>,
        mut held: bool,
    ) -> Result<(), Ending> {
        let pace = self.desk.pace;
        let mut since: Option<(bool, Instant)> = None;
        let mut calm: Option<(Instant, u64)> = None;
        loop {
            let away = item.as_deref_mut().is_some_and(Item::away);
            let engaged = (self.desk.engaged)();
            let mut state = self.shared.lock();
            if cancel.load(Ordering::SeqCst) {
                return Err(Ending::Cancelled);
            }
            if !self.shared.healthy() {
                state.deck.end();
                self.shared.publish(&state);
                return Err(Ending::Broken);
            }
            let now = Instant::now();
            let speech = self.speaks(&state);
            if engaged || speech {
                held = true;
                calm = None;
            } else if calm.is_none_or(|(_, seen)| seen != state.next_id) {
                calm = Some((now, state.next_id));
            }
            let settled = !held || calm.is_some_and(|(from, _)| now - from >= pace.settle);
            let clear = !engaged && !speech && !state.deck.paused();
            if clear
                && settled
                && let Some(item) = item.as_deref()
                && item.over
                && (!state.deck.alone() || away && item.feed.search.passed(now))
            {
                return Err(Ending::Finished(item.played()));
            }
            if !away && clear && settled {
                if item.is_none() {
                    return Ok(());
                }
                state.next_id += 1;
                state.deck.sounding = true;
                state.deck.yields = false;
                drop(state);
                if !(self.desk.engaged)() {
                    if let Some(item) = item {
                        item.over = false;
                    }
                    return Ok(());
                }
                drop(Claim(&self.shared));
                held = true;
                calm = None;
                continue;
            }
            let paused = state.deck.paused();
            let free = away && clear;
            let from = match since {
                Some((before, from)) if before == paused && !free => from,
                _ => now,
            };
            since = Some((paused, from));
            let limit = if paused { pace.pause } else { pace.hold };
            if now - from >= limit && !speech {
                eprintln!("media: ended (paused for too long)");
                state.deck.end();
                self.shared.publish(&state);
                return Err(Ending::Expired);
            }
            drop(self.shared.wait(state, TICK));
        }
    }

    fn speaks(&self, state: &State) -> bool {
        state.current.is_some() || self.shared.busy()
    }

    fn item(&self, entry: &Entry, cancel: &AtomicBool) -> Ending {
        if let Err(ending) = self.turn(cancel, None, false) {
            return ending;
        }
        let feed = match Feed::start(entry, &self.desk, &self.shared) {
            Ok(feed) => feed,
            Err(reason) => return Ending::Failed(reason),
        };
        let mut held = false;
        let format = loop {
            if cancel.load(Ordering::SeqCst) {
                return Ending::Cancelled;
            }
            held |= (self.desk.engaged)() || self.speaks(&self.shared.lock());
            match feed.next(TICK) {
                Some(Event::Format(format)) => break format,
                Some(Event::Failed(reason)) => {
                    return match self.turn(cancel, None, held) {
                        Ok(()) => Ending::Failed(reason),
                        Err(ending) => ending,
                    };
                }
                Some(Event::Block(_) | Event::Gap | Event::Heard(_) | Event::Over | Event::End)
                | None => {}
            }
        };
        let mut item = Item {
            feed,
            format,
            block: Vec::new(),
            offset: 0,
            last: None,
            gap: false,
            over: false,
            frames: 0,
            rising: None,
        };
        loop {
            if let Err(ending) = self.turn(cancel, Some(&mut item), held) {
                return ending;
            }
            match self.pass(&mut item, cancel) {
                Pass::Yielded { held: again } => held = again,
                Pass::Done(ending) => return ending,
            }
            if item.frames > 0 {
                item.rising = Some(0);
            }
        }
    }

    fn pass(&self, item: &mut Item, cancel: &AtomicBool) -> Pass {
        let _claim = Claim(&self.shared);
        let mut sink = match self.shared.sink.try_lock() {
            Ok(sink) => sink,
            Err(TryLockError::WouldBlock) => return Pass::Yielded { held: true },
            Err(TryLockError::Poisoned(_)) => {
                self.shared.fail_output();
                return Pass::Done(Ending::Broken);
            }
        };
        if !self.shared.healthy() || !sink.healthy() {
            self.shared.fail_output();
            return Pass::Done(Ending::Broken);
        }
        let pass = self.sound(item, &mut sink, cancel);
        if !sink.healthy() {
            self.shared.fail_output();
            return Pass::Done(Ending::Broken);
        }
        pass
    }

    fn sound(&self, item: &mut Item, sink: &mut Attenuated<Device>, cancel: &AtomicBool) -> Pass {
        let mut open = false;
        loop {
            if cancel.load(Ordering::SeqCst) {
                sink.discard();
                return Pass::Done(Ending::Cancelled);
            }
            if let Some(held) = self.yields() {
                if !open {
                    return Pass::Yielded { held };
                }
                let piece = item.fall();
                let written = piece.is_empty() || sink.write(&piece, cancel);
                return if written && sink.drain(cancel) {
                    Pass::Yielded { held }
                } else {
                    Self::cut(sink, cancel)
                };
            }
            if item.left() == 0 {
                if item.gap {
                    return if !open || sink.drain(cancel) {
                        Pass::Yielded { held: false }
                    } else {
                        Self::cut(sink, cancel)
                    };
                }
                match item.last.take() {
                    None => item.fill(TICK),
                    Some(last) => {
                        if open && !sink.drain(cancel) {
                            return Self::cut(sink, cancel);
                        }
                        return Pass::Done(match last {
                            Event::Failed(reason) => Ending::Failed(reason),
                            _ => Ending::Finished(item.played()),
                        });
                    }
                }
                continue;
            }
            if !open {
                sink.begin(item.format);
                open = true;
            }
            let mut piece = item.piece(PIECES_PER_SECOND);
            item.rise(&mut piece);
            if !sink.write(&piece, cancel) {
                return Self::cut(sink, cancel);
            }
        }
    }

    fn cut(sink: &mut Attenuated<Device>, cancel: &AtomicBool) -> Pass {
        sink.discard();
        Pass::Done(if cancel.load(Ordering::SeqCst) {
            Ending::Cancelled
        } else {
            Ending::Failed(output_failed())
        })
    }

    fn yields(&self) -> Option<bool> {
        let state = self.shared.lock();
        let held = state.current.is_some() || state.deck.yields;
        (held || state.deck.paused()).then_some(held)
    }
}

impl Shared {
    fn busy(&self) -> bool {
        self.workers.load(Ordering::SeqCst) > 0
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>, limit: Duration) -> MutexGuard<'a, State> {
        self.changed
            .wait_timeout(state, limit)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }
}

#[cfg(test)]
#[path = "deck_tests.rs"]
mod tests;
