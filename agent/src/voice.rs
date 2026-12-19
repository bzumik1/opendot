use crate::proto::{Fields, FrameError, Message, Value};
#[cfg(feature = "announce-https")]
use crate::session_time::Clock;
#[cfg(feature = "announce")]
use crate::{
    output::Order,
    speech::{Speaker, Ticket},
};
use std::{
    fmt,
    io::{self, BufRead, ErrorKind, Read, Write},
    mem,
    ops::{Deref, DerefMut},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant},
};

const PING_REQUEST: u32 = 7;
const PING_RESPONSE: u32 = 8;
pub const SUBSCRIBE_REQUEST: u32 = 89;
pub const RUN_REQUEST: u32 = 90;
pub const RUN_RESPONSE: u32 = 91;
pub const EVENT_RESPONSE: u32 = 92;
pub const AUDIO: u32 = 106;
pub const RESPONSE_FINISHED: u32 = 120;
#[cfg(feature = "announce")]
pub const ANNOUNCE_REQUEST: u32 = 119;
pub const CONFIGURATION_REQUEST: u32 = 121;
pub const CONFIGURATION_RESPONSE: u32 = 122;

const FEATURE_VOICE_ASSISTANT: u64 = 1;
const FEATURE_API_AUDIO: u64 = 4;
#[cfg(feature = "announce")]
const FEATURE_ANNOUNCE: u64 = 16;
const FEATURES: u64 = FEATURE_VOICE_ASSISTANT | FEATURE_API_AUDIO;

const SUBSCRIBE_API_AUDIO: u64 = 1 | 4;
const REQUEST_USE_VAD: u64 = 1;

const EVENT_ERROR: u64 = 0;
const EVENT_RUN_END: u64 = 2;
const EVENT_STT_END: u64 = 4;
const EVENT_INTENT_START: u64 = 5;
const EVENT_TTS_START: u64 = 7;
const EVENT_TTS_END: u64 = 8;
const EVENT_STT_VAD_END: u64 = 12;

pub const SAMPLE_RATE: usize = 16_000;
pub const FRAME_SAMPLES: usize = 512;
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 2;
pub const SEND_BUFFER: i32 = 16 * 1024;
pub const MAX_FRAMES: u32 = 937;
const DEFAULT_FRAMES: u32 = 94;
const MAX_LINE: u64 = 64;

pub const COMMANDS: &str = "start [FRAMES], stop, mute on|off|unknown, status";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supply {
    Frame,
    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    Pending,
    End,
    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    Lost,
}

const PENDING_RETRY: Duration = Duration::from_millis(4);

pub trait AudioSource: Send {
    fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply;
}

type MakeSource = Box<dyn Fn(u32) -> Option<Box<dyn AudioSource>> + Send + Sync>;

pub struct Synthetic {
    state: u32,
    frames: u32,
}

impl Synthetic {
    pub fn new(frames: u32) -> Self {
        Self { state: 1, frames }
    }
}

impl AudioSource for Synthetic {
    fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
        let Some(left) = self.frames.checked_sub(1) else {
            return Supply::End;
        };
        self.frames = left;
        for sample in frame.as_chunks_mut::<2>().0 {
            self.state = self
                .state
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            let value = (self.state.cast_signed() >> 19) as i16;
            *sample = value.to_le_bytes();
        }
        Supply::Frame
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mute {
    Unknown,
    On,
    Off,
}

impl Mute {
    fn strictest(self, other: Mute) -> Mute {
        match (self, other) {
            (Mute::On, _) | (_, Mute::On) => Mute::On,
            (Mute::Off, Mute::Off) => Mute::Off,
            _ => Mute::Unknown,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Muted,
    MuteUnknown,
    NoClient,
    Busy,
    Length,
    InputClosed,
    #[cfg(feature = "simulated-peripherals")]
    Signalling,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Muted => f.write_str("muted"),
            Self::MuteUnknown => f.write_str("the mute state is unknown"),
            Self::NoClient => f.write_str("no Assist client is subscribed"),
            Self::Busy => f.write_str("a run is active"),
            Self::Length => write!(f, "use 1-{MAX_FRAMES} frames"),
            Self::InputClosed => f.write_str("the input is not open"),
            #[cfg(feature = "simulated-peripherals")]
            Self::Signalling => f.write_str("the signalling is faulty"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Starting { deadline: Instant },
    Requested { deadline: Instant },
    Streaming { started: Instant },
    AwaitingEnd { deadline: Instant },
    Aborting { deadline: Instant },
    Draining { deadline: Instant },
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting { .. } => "starting",
            Self::Requested { .. } => "requested",
            Self::Streaming { .. } => "streaming",
            Self::AwaitingEnd { .. } => "awaiting the end",
            Self::Aborting { .. } => "aborting",
            Self::Draining { .. } => "draining",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub mute: Mute,
    #[cfg_attr(not(feature = "simulated-peripherals"), allow(dead_code))]
    pub closings: u64,
    pub subscribed: bool,
    pub phase: &'static str,
    pub run: u32,
    pub sent: u32,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mute = match self.mute {
            Mute::Unknown => "unknown",
            Mute::On => "on",
            Mute::Off => "off",
        };
        let client = if self.subscribed { "yes" } else { "no" };
        write!(
            f,
            "mute {mute}, client {client}, run {} {}, {} frames sent",
            self.run, self.phase, self.sent
        )
    }
}

#[derive(Clone)]
pub struct Timing {
    pub frame: Duration,
    pub response: Duration,
    pub end: Duration,
    pub drain: Duration,
    pub lag: Duration,
    pub probe: Duration,
    pub answer: Duration,
    pub claim: Duration,
    pub run: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            frame: Duration::from_micros((FRAME_SAMPLES * 1_000_000 / SAMPLE_RATE) as u64),
            response: Duration::from_secs(10),
            end: Duration::from_secs(60),
            drain: Duration::from_secs(2),
            lag: Duration::from_secs(1),
            probe: Duration::from_millis(500),
            answer: Duration::from_secs(1),
            claim: Duration::from_secs(10),
            run: Duration::from_secs(32),
        }
    }
}

struct Client {
    id: u64,
    waker: Arc<UnixStream>,
}

struct Waiting {
    client: Client,
    since: Instant,
}

struct Probe {
    since: Instant,
    sent: bool,
    answered: bool,
}

#[cfg(feature = "announce")]
struct Speech {
    id: u64,
    announcement: bool,
    ticket: Arc<Ticket>,
}

struct Inner {
    next_id: u64,
    mute: Mute,
    switch: Option<Mute>,
    closings: u64,
    #[cfg(feature = "simulated-peripherals")]
    faulty: bool,
    owner: Option<Client>,
    waiting: Option<Waiting>,
    phase: Phase,
    source: Option<Box<dyn AudioSource>>,
    responding: bool,
    #[cfg(feature = "announce")]
    speech: Option<Speech>,
    unanswered: bool,
    ended: bool,
    probe: Option<Probe>,
    run: u32,
    sent: u32,
}

impl Inner {
    fn mute(&self) -> Mute {
        self.switch
            .map_or(self.mute, |switch| self.mute.strictest(switch))
    }

    fn owned_by(&self, id: u64) -> bool {
        self.owner.as_ref().is_some_and(|owner| owner.id == id)
    }

    fn settle(&mut self, phase: Phase, why: &str) {
        self.source = None;
        self.phase = phase;
        eprintln!(
            "voice: run {} {}, {why}, {} frames sent",
            self.run,
            phase.name(),
            self.sent
        );
    }

    fn abort(&mut self, why: &str, drain: Duration) {
        let phase = match self.phase {
            Phase::Idle | Phase::Aborting { .. } | Phase::Draining { .. } => return,
            Phase::Starting { .. } => Phase::Idle,
            _ => Phase::Aborting {
                deadline: Instant::now() + drain,
            },
        };
        self.settle(phase, why);
    }

    fn drop_run(&mut self, why: &str) {
        if self.phase != Phase::Idle {
            self.settle(Phase::Idle, why);
        }
    }

    #[cfg(feature = "announce")]
    fn played(&self) -> Option<bool> {
        self.speech
            .as_ref()
            .map_or(Some(false), |speech| speech.ticket.played())
    }

    #[cfg(not(feature = "announce"))]
    fn played(&self) -> Option<bool> {
        Some(false)
    }

    #[cfg(feature = "announce")]
    fn announcing(&self) -> bool {
        self.speech
            .as_ref()
            .is_some_and(|speech| speech.announcement)
    }

    #[cfg(not(feature = "announce"))]
    fn announcing(&self) -> bool {
        false
    }

    fn due(&self) -> Option<bool> {
        let settled = match self.phase {
            Phase::Idle | Phase::Starting { .. } => true,
            Phase::Draining { .. } => self.announcing(),
            _ => false,
        };
        self.played().filter(|_| self.responding && settled)
    }

    fn wake(&self) {
        if let Some(owner) = &self.owner {
            let _ = (&*owner.waker).write(&[0]);
        }
    }
}

pub trait Outlet {
    fn writable(&self) -> io::Result<bool>;
    fn send(&mut self, kind: u32, payload: &[u8]) -> io::Result<()>;
}

#[derive(Debug, Default)]
pub struct Wait {
    pub until: Option<Instant>,
    pub writable: bool,
}

impl Wait {
    fn until(deadline: Instant) -> Self {
        Self {
            until: Some(deadline),
            writable: false,
        }
    }

    fn writable(deadline: Instant) -> Self {
        Self {
            until: Some(deadline),
            writable: true,
        }
    }

    fn or(self, other: Self) -> Self {
        Self {
            until: self.until.into_iter().chain(other.until).min(),
            writable: self.writable || other.writable,
        }
    }
}

type Reply = Option<(u32, Vec<u8>)>;

type Observer = Box<dyn Fn() + Send + Sync>;

struct Locked<'a> {
    inner: MutexGuard<'a, Inner>,
    before: (Mute, u64, &'static str),
    observer: Option<&'a Observer>,
}

impl Locked<'_> {
    fn seen(inner: &Inner) -> (Mute, u64, &'static str) {
        (inner.mute(), inner.closings, inner.phase.name())
    }
}

impl Deref for Locked<'_> {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.inner
    }
}

impl DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut Inner {
        &mut self.inner
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        if let Some(observer) = self.observer
            && Self::seen(&self.inner) != self.before
        {
            observer();
        }
    }
}

pub struct Voice {
    timing: Timing,
    make_source: MakeSource,
    inner: Mutex<Inner>,
    observer: OnceLock<Observer>,
    #[cfg(feature = "announce")]
    speaker: OnceLock<Arc<dyn Speaker>>,
}

impl Voice {
    pub fn synthetic() -> Self {
        Self::with_timing(Timing::default())
    }

    fn with_timing(timing: Timing) -> Self {
        Self::with_source(
            timing,
            Box::new(|frames| Some(Box::new(Synthetic::new(frames)))),
        )
    }

    pub fn with_source(timing: Timing, make_source: MakeSource) -> Self {
        Self {
            timing,
            make_source,
            inner: Mutex::new(Inner {
                next_id: 0,
                mute: Mute::Unknown,
                switch: None,
                closings: 0,
                #[cfg(feature = "simulated-peripherals")]
                faulty: false,
                owner: None,
                waiting: None,
                phase: Phase::Idle,
                source: None,
                responding: false,
                #[cfg(feature = "announce")]
                speech: None,
                unanswered: false,
                ended: false,
                probe: None,
                run: 0,
                sent: 0,
            }),
            observer: OnceLock::new(),
            #[cfg(feature = "announce")]
            speaker: OnceLock::new(),
        }
    }

    #[cfg(feature = "announce")]
    pub fn set_speaker(&self, speaker: Arc<dyn Speaker>) -> bool {
        self.speaker.set(speaker).is_ok()
    }

    #[cfg(feature = "announce")]
    fn answer(&self, id: u64, payload: &[u8], order: Order) -> io::Result<()> {
        let mut inner = self.lock();
        let expected = matches!(inner.phase, Phase::AwaitingEnd { .. }) && !inner.unanswered;
        if !inner.owned_by(id) || !expected {
            return Ok(());
        }
        let (Some(speaker), Some(owner)) = (self.speaker.get(), &inner.owner) else {
            return Ok(());
        };
        let Some(url) = answer_url(payload)? else {
            eprintln!("voice: the answer has no audio");
            return Ok(());
        };
        let ticket = Ticket::new(Arc::clone(&owner.waker));
        match speaker.speak(&[url], order, ticket.completion()) {
            Ok(id) => {
                inner.responding = true;
                inner.speech = Some(Speech {
                    id,
                    announcement: false,
                    ticket,
                });
                eprintln!("voice: run {} answer playing", inner.run);
            }
            Err(reason) => eprintln!("voice: the answer is not played, {reason}"),
        }
        Ok(())
    }

    #[cfg(feature = "announce")]
    fn announce(&self, id: u64, payload: &[u8], order: Order) -> io::Result<Reply> {
        let (urls, conversation) = announcement(payload)?;
        let Some(speaker) = self.speaker.get() else {
            return Ok(None);
        };
        let mut inner = self.lock();
        let Some(owner) = inner.owner.as_ref().filter(|owner| owner.id == id) else {
            return Ok(Some((RESPONSE_FINISHED, Vec::new())));
        };
        let ticket = Ticket::new(Arc::clone(&owner.waker));
        let done = ticket.completion();
        inner.abort("an announcement came", self.timing.drain);
        let spoken = if conversation {
            Err("a conversation after it is not supported".into())
        } else if urls.is_empty() {
            Err("it has no audio".into())
        } else {
            speaker.speak(&urls, order, done)
        };
        let id = match spoken {
            Ok(id) => {
                eprintln!("voice: announcement playing");
                id
            }
            Err(reason) => {
                eprintln!("voice: the announcement is not played, {reason}");
                self.hush(&inner);
                0
            }
        };
        inner.responding = true;
        inner.speech = Some(Speech {
            id,
            announcement: true,
            ticket,
        });
        Ok(None)
    }

    #[cfg(feature = "announce")]
    fn hush(&self, inner: &Inner) {
        if let (Some(speaker), Some(speech)) = (self.speaker.get(), &inner.speech) {
            speaker.hush(speech.id);
        }
    }

    #[cfg(feature = "announce")]
    pub fn listening(&self) -> bool {
        matches!(
            self.lock().phase,
            Phase::Starting { .. } | Phase::Requested { .. } | Phase::Streaming { .. }
        )
    }

    pub fn features(&self) -> u64 {
        #[cfg(feature = "announce")]
        if self.speaker.get().is_some() {
            return FEATURES | FEATURE_ANNOUNCE;
        }
        FEATURES
    }

    fn lock(&self) -> Locked<'_> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Locked {
            before: Locked::seen(&inner),
            inner,
            observer: self.observer.get(),
        }
    }

    #[cfg(feature = "simulated-peripherals")]
    pub fn observe(&self, observer: impl Fn() + Send + Sync + 'static) -> bool {
        self.observer.set(Box::new(observer)).is_ok()
    }

    pub fn status(&self) -> Status {
        let inner = self.lock();
        Status {
            mute: inner.mute(),
            closings: inner.closings,
            subscribed: inner.owner.is_some(),
            phase: inner.phase.name(),
            run: inner.run,
            sent: inner.sent,
        }
    }

    pub fn start(&self, frames: u32) -> Result<(), Refused> {
        let mut inner = self.lock();
        match inner.mute() {
            Mute::Unknown => return Err(Refused::MuteUnknown),
            Mute::On => return Err(Refused::Muted),
            Mute::Off => {}
        }
        #[cfg(feature = "simulated-peripherals")]
        if inner.faulty {
            return Err(Refused::Signalling);
        }
        if !(1..=MAX_FRAMES).contains(&frames) {
            return Err(Refused::Length);
        }
        if inner.owner.is_none() {
            return Err(Refused::NoClient);
        }
        if inner.phase != Phase::Idle {
            return Err(Refused::Busy);
        }
        let source = (self.make_source)(frames).ok_or(Refused::InputClosed)?;
        inner.run = inner.run.wrapping_add(1);
        inner.sent = 0;
        inner.source = Some(source);
        inner.phase = Phase::Starting {
            deadline: Instant::now() + self.timing.response,
        };
        #[cfg(feature = "announce")]
        if let Some(speaker) = self.speaker.get() {
            speaker.interrupt();
        }
        inner.wake();
        Ok(())
    }

    pub fn stop(&self) {
        let mut inner = self.lock();
        inner.abort("stopped", self.timing.drain);
        #[cfg(feature = "announce")]
        self.hush(&inner);
        inner.wake();
    }

    pub fn set_mute(&self, mute: Mute) {
        self.change_mute(|inner| inner.mute = mute);
    }

    #[cfg(feature = "simulated-peripherals")]
    pub fn set_switch(&self, mute: Mute) {
        self.change_mute(|inner| inner.switch = Some(mute));
    }

    #[cfg(feature = "simulated-peripherals")]
    pub fn set_faulty(&self, faulty: bool) {
        let mut inner = self.lock();
        inner.faulty = faulty;
        if faulty {
            inner.abort("the signalling failed", self.timing.drain);
            inner.wake();
        }
    }

    fn change_mute(&self, change: impl FnOnce(&mut Inner)) {
        let mut inner = self.lock();
        let before = inner.mute();
        change(&mut inner);
        if inner.mute() != Mute::Off {
            if before == Mute::Off {
                inner.closings += 1;
            }
            inner.abort("muted", self.timing.drain);
            inner.wake();
        }
    }

    pub fn attach(&self) -> io::Result<Link<'_>> {
        let (wake, waker) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        let mut inner = self.lock();
        inner.next_id += 1;
        Ok(Link {
            voice: self,
            id: inner.next_id,
            wake,
            #[cfg(feature = "announce-https")]
            clock: None,
            waker: Arc::new(waker),
        })
    }

    fn release(&self, id: u64, why: &str) -> bool {
        let mut inner = self.lock();
        if inner.waiting.as_ref().is_some_and(|w| w.client.id == id) {
            inner.waiting = None;
        }
        if !inner.owned_by(id) {
            return true;
        }
        inner.drop_run(why);
        inner.responding = false;
        #[cfg(feature = "announce")]
        {
            self.hush(&inner);
            inner.speech = None;
        }
        inner.probe = None;
        eprintln!("voice: client gone, {why}");
        inner.owner = inner.waiting.take().map(|waiting| waiting.client);
        if inner.owner.is_some() {
            eprintln!("voice: the waiting client is subscribed");
        }
        !mem::take(&mut inner.unanswered)
    }

    fn claim(&self, id: u64, waker: &Arc<UnixStream>) {
        let mut inner = self.lock();
        if inner.owned_by(id) {
            return;
        }
        let client = Client {
            id,
            waker: Arc::clone(waker),
        };
        if inner.owner.is_none() {
            inner.owner = Some(client);
            eprintln!("voice: client subscribed");
            return;
        }
        let since = inner
            .waiting
            .as_ref()
            .map_or_else(Instant::now, |w| w.since);
        inner.waiting = Some(Waiting { client, since });
        inner.wake();
        eprintln!("voice: another client wants to subscribe, checking the current one");
    }

    fn respond(&self, id: u64, port: u64, error: bool) -> Reply {
        let mut inner = self.lock();
        if !inner.owned_by(id) {
            return None;
        }
        let answered = mem::take(&mut inner.unanswered);
        match inner.phase {
            Phase::Requested { .. } | Phase::Aborting { .. } | Phase::Draining { .. }
                if answered && error =>
            {
                inner.settle(Phase::Idle, "refused by the client");
            }
            Phase::Requested { .. } if port != 0 => {
                inner.abort("the client wants UDP audio", self.timing.drain);
            }
            Phase::Requested { .. } => {
                inner.phase = Phase::Streaming {
                    started: Instant::now(),
                };
                eprintln!("voice: run {} streaming", inner.run);
            }
            Phase::Streaming { .. } | Phase::AwaitingEnd { .. } if error || port != 0 => {
                inner.abort("the client took its answer back", self.timing.drain);
            }
            Phase::Draining { .. } if answered && inner.ended => {
                inner.settle(Phase::Idle, "ended by the client");
            }
            Phase::Idle | Phase::Starting { .. } | Phase::Draining { .. } if !error => {
                return Some((RUN_REQUEST, Vec::new()));
            }
            _ => {}
        }
        None
    }

    fn pong(&self, id: u64) {
        let mut inner = self.lock();
        if !inner.owned_by(id) {
            return;
        }
        if let Some(probe) = &mut inner.probe
            && probe.sent
        {
            probe.answered = true;
            if inner.waiting.take().is_some() {
                eprintln!("voice: subscription refused, the current client answers");
            }
        }
    }

    fn event(&self, id: u64, kind: u64) {
        let mut inner = self.lock();
        if !inner.owned_by(id) || matches!(inner.phase, Phase::Idle | Phase::Starting { .. }) {
            return;
        }
        eprintln!("voice: run {} event {}", inner.run, event_name(kind));
        if kind == EVENT_TTS_START {
            inner.responding = true;
        }
        match (kind, inner.phase) {
            (EVENT_RUN_END, _) if !inner.unanswered => {
                inner.settle(Phase::Idle, "ended by the client");
            }
            (EVENT_RUN_END, phase) => {
                inner.ended = true;
                if !matches!(phase, Phase::Draining { .. }) {
                    let deadline = Instant::now() + self.timing.drain;
                    inner.settle(Phase::Draining { deadline }, "ended before the response");
                }
            }
            (EVENT_ERROR, _) => inner.abort("the client reported an error", self.timing.drain),
            (
                EVENT_STT_VAD_END | EVENT_STT_END | EVENT_INTENT_START | EVENT_TTS_START
                | EVENT_TTS_END,
                Phase::Requested { .. } | Phase::Streaming { .. },
            ) => {
                let deadline = Instant::now() + self.timing.end;
                inner.settle(Phase::AwaitingEnd { deadline }, "the client heard enough");
            }
            _ => {}
        }
        #[cfg(feature = "announce")]
        if kind == EVENT_ERROR {
            self.hush(&inner);
        }
    }

    pub fn step(&self, id: u64, outlet: &mut dyn Outlet) -> io::Result<Wait> {
        let mut inner = self.lock();
        if !inner.owned_by(id) {
            return Ok(Wait::default());
        }
        let alive = self.probe(&mut inner, outlet)?;
        let wait = self.advance(&mut inner, outlet)?;
        Ok(wait.or(alive))
    }

    fn probe(&self, inner: &mut Inner, outlet: &mut dyn Outlet) -> io::Result<Wait> {
        let now = Instant::now();
        let waiting = inner.waiting.as_ref().map(|w| w.since + self.timing.claim);
        if waiting.is_some_and(|deadline| now >= deadline) {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "no answer while another voice client waits",
            ));
        }
        let late = |probe: &Probe| !probe.answered && now >= probe.since + self.timing.answer;
        if matches!(inner.phase, Phase::Streaming { .. }) && inner.probe.as_ref().is_some_and(late)
        {
            inner.abort("the client does not answer", self.timing.drain);
        }
        let streaming = matches!(inner.phase, Phase::Streaming { .. });
        if !streaming && waiting.is_none() {
            return Ok(Wait::default());
        }
        let probe = match &mut inner.probe {
            Some(probe) if !probe.answered => probe,
            Some(probe) if waiting.is_none() && now < probe.since + self.timing.probe => {
                return Ok(Wait::until(probe.since + self.timing.probe));
            }
            _ => inner.probe.insert(Probe {
                since: now,
                sent: false,
                answered: false,
            }),
        };
        if !probe.sent && outlet.writable()? {
            outlet.send(PING_REQUEST, &[])?;
            probe.sent = true;
        }
        let answer = streaming.then_some(probe.since + self.timing.answer);
        Ok(Wait {
            until: answer.into_iter().chain(waiting).min(),
            writable: !probe.sent,
        })
    }

    fn advance(&self, inner: &mut Inner, outlet: &mut dyn Outlet) -> io::Result<Wait> {
        loop {
            let now = Instant::now();
            if let Some(played) = inner.due()
                && outlet.writable()?
            {
                let what = if inner.announcing() {
                    "announcement"
                } else {
                    "answer"
                };
                let finished = Message::default().bool(1, played);
                outlet.send(RESPONSE_FINISHED, &finished.into_bytes())?;
                inner.responding = false;
                #[cfg(feature = "announce")]
                {
                    inner.speech = None;
                }
                let played = if played { "played" } else { "not played" };
                eprintln!("voice: {what} reported as {played}");
            }
            match inner.phase {
                Phase::Idle if inner.due().is_some() => {
                    return Ok(Wait::writable(now + self.timing.drain));
                }
                Phase::Idle => return Ok(Wait::default()),
                Phase::Starting { deadline } if now >= deadline => {
                    inner.settle(Phase::Idle, "the request could not be sent");
                }
                Phase::Starting { deadline } => {
                    if inner.responding && inner.due().is_none() {
                        return Ok(Wait::until(deadline));
                    }
                    if inner.responding || !outlet.writable()? {
                        return Ok(Wait::writable(deadline));
                    }
                    outlet.send(RUN_REQUEST, &run_request())?;
                    inner.unanswered = true;
                    inner.ended = false;
                    inner.phase = Phase::Requested {
                        deadline: now + self.timing.response,
                    };
                    eprintln!("voice: run {} requested", inner.run);
                }
                Phase::Requested { deadline } if now >= deadline => {
                    inner.abort("no response from the client", self.timing.drain);
                }
                Phase::AwaitingEnd { deadline } if now >= deadline => {
                    inner.abort("no end from the client", self.timing.drain);
                }
                Phase::Requested { deadline } | Phase::AwaitingEnd { deadline } => {
                    return Ok(Wait::until(deadline));
                }
                Phase::Streaming { started } => {
                    let due = started + self.timing.frame * inner.sent;
                    if now < due {
                        return Ok(Wait::until(due));
                    }
                    if now >= started + self.timing.run {
                        inner.abort("the run is too long", self.timing.drain);
                        continue;
                    }
                    if now - due > self.timing.lag {
                        inner.abort("the connection is too slow", self.timing.drain);
                        continue;
                    }
                    if !outlet.writable()? {
                        return Ok(Wait::writable(due + self.timing.lag));
                    }
                    let mut frame = [0u8; FRAME_BYTES];
                    let read = inner
                        .source
                        .as_mut()
                        .map_or(Supply::End, |source| source.read(&mut frame));
                    match read {
                        Supply::Frame => {
                            let message = Message::default().bytes(1, &frame).into_bytes();
                            outlet.send(AUDIO, &message)?;
                            inner.sent += 1;
                            return Ok(Wait::until(started + self.timing.frame * inner.sent));
                        }
                        Supply::Pending => return Ok(Wait::until(now + PENDING_RETRY)),
                        Supply::Lost => {
                            inner.abort("the input closed", self.timing.drain);
                            continue;
                        }
                        Supply::End => {}
                    }
                    outlet.send(AUDIO, &Message::default().bool(2, true).into_bytes())?;
                    let deadline = now + self.timing.end;
                    inner.settle(Phase::AwaitingEnd { deadline }, "the source is empty");
                }
                Phase::Aborting { deadline } => {
                    if !outlet.writable()? {
                        if now >= deadline {
                            return Err(io::Error::new(
                                ErrorKind::TimedOut,
                                "cannot send the voice stop",
                            ));
                        }
                        return Ok(Wait::writable(deadline));
                    }
                    outlet.send(RUN_REQUEST, &[])?;
                    inner.phase = Phase::Draining {
                        deadline: now + self.timing.drain,
                    };
                }
                Phase::Draining { deadline } if now >= deadline => {
                    if inner.unanswered {
                        return Err(io::Error::new(
                            ErrorKind::TimedOut,
                            "no response to the voice request",
                        ));
                    }
                    inner.settle(Phase::Idle, "no end after the stop");
                }
                Phase::Draining { deadline } if inner.due().is_some() => {
                    return Ok(Wait::writable(deadline));
                }
                Phase::Draining { deadline } => return Ok(Wait::until(deadline)),
            }
        }
    }
}

pub fn clear_wake(mut wake: &UnixStream) {
    let mut bytes = [0u8; 64];
    while matches!(wake.read(&mut bytes), Ok(read) if read == bytes.len()) {}
}

pub struct Link<'a> {
    pub voice: &'a Voice,
    pub id: u64,
    pub wake: UnixStream,
    #[cfg(feature = "announce-https")]
    pub clock: Option<Arc<Clock>>,
    waker: Arc<UnixStream>,
}

impl Link<'_> {
    #[cfg(feature = "announce")]
    fn order(&self) -> Order {
        Order {
            #[cfg(feature = "announce-https")]
            clock: self.clock.clone(),
            ..Order::now()
        }
    }

    pub fn receive(&self, kind: u32, payload: &[u8]) -> io::Result<Reply> {
        match kind {
            SUBSCRIBE_REQUEST => {
                let [subscribe, flags] = numbers(payload, [1, 2])?;
                if subscribe == 0 {
                    if !self.voice.release(self.id, "unsubscribed") {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "unsubscribed before the voice response",
                        ));
                    }
                } else if flags & SUBSCRIBE_API_AUDIO == 0 {
                    eprintln!("voice: subscription ignored, the client does not take API audio");
                } else {
                    self.voice.claim(self.id, &self.waker);
                }
                Ok(None)
            }
            RUN_RESPONSE => {
                let [port, error] = numbers(payload, [1, 2])?;
                Ok(self.voice.respond(self.id, port, error != 0))
            }
            EVENT_RESPONSE => {
                let [event] = numbers(payload, [1])?;
                self.voice.event(self.id, event);
                #[cfg(feature = "announce")]
                if event == EVENT_TTS_END {
                    self.voice.answer(self.id, payload, self.order())?;
                }
                Ok(None)
            }
            PING_RESPONSE => {
                self.voice.pong(self.id);
                Ok(None)
            }
            #[cfg(feature = "announce")]
            ANNOUNCE_REQUEST => self.voice.announce(self.id, payload, self.order()),
            CONFIGURATION_REQUEST => Ok(Some((CONFIGURATION_RESPONSE, Vec::new()))),
            _ => Ok(None),
        }
    }
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        self.voice.release(self.id, "disconnected");
    }
}

fn numbers<const N: usize>(payload: &[u8], wanted: [u32; N]) -> io::Result<[u64; N]> {
    let mut found = [0; N];
    for field in Fields::new(payload) {
        let (field, value) = field.map_err(malformed)?;
        if let Some(index) = wanted.iter().position(|w| *w == field) {
            let Value::Varint(value) = value else {
                return Err(malformed(FrameError::WireType));
            };
            found[index] = value;
        }
    }
    Ok(found)
}

#[cfg(feature = "announce")]
fn answer_url(payload: &[u8]) -> io::Result<Option<&str>> {
    let mut url = None;
    for field in Fields::new(payload) {
        let (2, Value::Bytes(data)) = field.map_err(malformed)? else {
            continue;
        };
        let (mut name, mut value): (&[u8], &[u8]) = (&[], &[]);
        for field in Fields::new(data) {
            match field.map_err(malformed)? {
                (1, Value::Bytes(bytes)) => name = bytes,
                (2, Value::Bytes(bytes)) => value = bytes,
                _ => {}
            }
        }
        if name == b"url" {
            url = std::str::from_utf8(value)
                .ok()
                .filter(|url| !url.is_empty());
        }
    }
    Ok(url)
}

#[cfg(feature = "announce")]
fn announcement(payload: &[u8]) -> io::Result<(Vec<&str>, bool)> {
    let (mut media, mut before, mut conversation) = ("", "", false);
    for field in Fields::new(payload) {
        match field.map_err(malformed)? {
            (1, Value::Bytes(url)) => media = std::str::from_utf8(url).unwrap_or_default(),
            (3, Value::Bytes(url)) => before = std::str::from_utf8(url).unwrap_or_default(),
            (4, Value::Varint(start)) => conversation = start != 0,
            _ => {}
        }
    }
    let urls = [before, media];
    let urls = urls.into_iter().filter(|url| !url.is_empty()).collect();
    Ok((urls, conversation))
}

fn malformed(error: FrameError) -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        format!("malformed voice message: {error:?}"),
    )
}

fn run_request() -> Vec<u8> {
    let audio_settings = Message::default().float(3, 1.0).into_bytes();
    Message::default()
        .bool(1, true)
        .uint(3, REQUEST_USE_VAD)
        .bytes(4, &audio_settings)
        .into_bytes()
}

fn event_name(kind: u64) -> &'static str {
    match kind {
        EVENT_ERROR => "error",
        1 => "run-start",
        EVENT_RUN_END => "run-end",
        3 => "stt-start",
        EVENT_STT_END => "stt-end",
        EVENT_INTENT_START => "intent-start",
        6 => "intent-end",
        EVENT_TTS_START => "tts-start",
        EVENT_TTS_END => "tts-end",
        9 => "wake-word-start",
        10 => "wake-word-end",
        11 => "stt-vad-start",
        EVENT_STT_VAD_END => "stt-vad-end",
        13 => "wake-word-rejected",
        98 => "tts-stream-start",
        99 => "tts-stream-end",
        100 => "intent-progress",
        _ => "unknown",
    }
}

fn command(voice: &Voice, line: &str) -> Result<(), String> {
    let words: Vec<_> = line.split_whitespace().collect();
    match words[..] {
        [] => return Ok(()),
        ["start"] => voice.start(DEFAULT_FRAMES).map_err(|e| e.to_string())?,
        ["start", frames] => {
            let frames = frames.parse().map_err(|_| Refused::Length.to_string())?;
            voice.start(frames).map_err(|e| e.to_string())?;
        }
        ["stop"] => voice.stop(),
        ["mute", "on"] => voice.set_mute(Mute::On),
        ["mute", "off"] => voice.set_mute(Mute::Off),
        ["mute", "unknown"] => voice.set_mute(Mute::Unknown),
        ["status"] => {}
        _ => return Err(format!("unknown command, use {COMMANDS}")),
    }
    eprintln!("voice: {}", voice.status());
    Ok(())
}

pub fn console(voice: &Voice, input: &mut dyn BufRead) {
    let reason = loop {
        let mut line = Vec::new();
        match input.take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(0) => break "end of input",
            Ok(_) if line.len() as u64 == MAX_LINE && line.last() != Some(&b'\n') => {
                break "line too long";
            }
            Ok(_) => {}
            Err(_) => break "input error",
        }
        if let Err(reason) = command(voice, &String::from_utf8_lossy(&line)) {
            eprintln!("voice: refused, {reason}");
        }
    };
    voice.set_mute(Mute::Unknown);
    eprintln!("voice: console closed, {reason}; the mute state is unknown");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        Config, Server,
        tests::{KEY, NoiseClient, identity, noise_config, start},
    };
    use std::{collections::HashSet, net::SocketAddr, thread};

    const HELLO: u16 = 1;
    const DISCONNECT: u16 = 5;
    const PING: u16 = 7;
    const PONG: u32 = 8;
    const DEVICE_INFO: u16 = 9;

    fn timing() -> Timing {
        Timing {
            frame: Duration::from_millis(5),
            response: Duration::from_secs(5),
            end: Duration::from_secs(5),
            drain: Duration::from_secs(5),
            lag: Duration::from_secs(5),
            probe: Duration::from_millis(20),
            answer: Duration::from_secs(5),
            claim: Duration::from_secs(5),
            run: Duration::from_secs(30),
        }
    }

    fn serve(timing: Timing) -> (Arc<Voice>, SocketAddr) {
        let voice = Arc::new(Voice::with_timing(timing));
        let mut config = noise_config();
        config.voice = Some(Arc::clone(&voice));
        (voice, start(config))
    }

    fn connect(addr: SocketAddr) -> NoiseClient {
        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        client.send(HELLO, &[]);
        client.expect(2);
        client
    }

    fn subscribe(client: &mut NoiseClient, flags: u64) {
        let request = Message::default().bool(1, true).uint(2, flags);
        client.send(SUBSCRIBE_REQUEST as u16, &request.into_bytes());
        sync(client);
    }

    fn sync(client: &mut NoiseClient) {
        client.send(PING, &[]);
        client.expect(PONG);
    }

    fn event(client: &mut NoiseClient, kind: u64) {
        let data = Message::default()
            .string(1, "text")
            .string(2, "secret words");
        let event = Message::default()
            .uint(1, kind)
            .bytes(2, &data.into_bytes());
        client.send(EVENT_RESPONSE as u16, &event.into_bytes());
    }

    fn accept(client: &mut NoiseClient) {
        assert_eq!(client.expect(RUN_REQUEST), run_request());
        client.send(RUN_RESPONSE as u16, &[]);
    }

    fn ready(timing: Timing) -> (Arc<Voice>, SocketAddr, NoiseClient) {
        let (voice, addr) = serve(timing);
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        voice.set_mute(Mute::Off);
        (voice, addr, client)
    }

    fn audio(payload: &[u8]) -> Option<Vec<u8>> {
        let mut data = None;
        for field in Fields::new(payload) {
            match field.unwrap() {
                (1, Value::Bytes(bytes)) => data = Some(bytes.to_vec()),
                (2, Value::Varint(1)) => {}
                other => panic!("{other:?}"),
            }
        }
        data
    }

    fn expected(frames: u32) -> Vec<Vec<u8>> {
        let mut source = Synthetic::new(frames);
        let mut frame = [0u8; FRAME_BYTES];
        let mut all = Vec::new();
        while source.read(&mut frame) == Supply::Frame {
            all.push(frame.to_vec());
        }
        all
    }

    fn wait_phase(voice: &Voice, phase: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while voice.status().phase != phase {
            assert!(Instant::now() < deadline, "{} != {phase}", voice.status());
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn full_run(voice: &Voice, client: &mut NoiseClient, frames: u32) {
        voice.start(frames).unwrap();
        accept(client);
        let received: Vec<_> = (0..frames)
            .map(|_| audio(&client.expect(AUDIO)).unwrap())
            .collect();
        assert_eq!(received, expected(frames));
        assert_eq!(client.expect(AUDIO), [0x10, 1]);
        event(client, EVENT_RUN_END);
        wait_phase(voice, "idle");
    }

    fn expect_silence(client: &mut NoiseClient) {
        thread::sleep(Duration::from_millis(100));
        sync(client);
    }

    fn cut(voice: &Voice, client: &mut NoiseClient, act: impl Fn(&Voice)) {
        voice.start(MAX_FRAMES).unwrap();
        accept(client);
        let wanted = expected(MAX_FRAMES);
        for frame in &wanted[..5] {
            assert_eq!(audio(&client.expect(AUDIO)).as_ref(), Some(frame));
        }
        act(voice);
        let sent = voice.status().sent as usize;
        let mut received = 5;
        loop {
            let (kind, payload) = client.receive().unwrap();
            if kind == RUN_REQUEST {
                assert!(payload.is_empty());
                break;
            }
            assert_eq!(kind, AUDIO);
            assert_eq!(audio(&payload).as_ref(), Some(&wanted[received]));
            received += 1;
        }
        assert_eq!(received, sent);
        expect_silence(client);
        assert_eq!(voice.status().sent as usize, sent);
        assert!(voice.lock().source.is_none());
        event(client, EVENT_RUN_END);
        wait_phase(voice, "idle");
    }

    #[test]
    fn synthetic_frames_are_distinct_and_bounded() {
        let frames = expected(MAX_FRAMES);
        assert_eq!(frames.len(), MAX_FRAMES as usize);
        assert_eq!(frames.iter().collect::<HashSet<_>>().len(), frames.len());
        assert_eq!(frames[0][..2], 1937i16.to_le_bytes());
        assert_eq!(frames[0], expected(1)[0]);
        assert_eq!(Timing::default().frame, Duration::from_millis(32));
        assert!(Timing::default().frame * MAX_FRAMES < Timing::default().run);
    }

    #[test]
    fn off_by_default() {
        let addr = start(noise_config());
        let mut client = connect(addr);
        client.send(DEVICE_INFO, &[]);
        let info = client.expect(10);
        assert!(Fields::new(&info).all(|field| field.unwrap().0 != 17));
        subscribe(&mut client, 4);
        client.send(CONFIGURATION_REQUEST as u16, &[]);
        client.send(RUN_RESPONSE as u16, &[]);
        expect_silence(&mut client);
    }

    #[test]
    fn needs_encryption() {
        let mut config = Config::new(identity(), Arc::new(|| None));
        config.voice = Some(Arc::new(Voice::synthetic()));
        assert!(Server::bind("127.0.0.1:0".parse().unwrap(), config).is_err());
    }

    #[test]
    fn advertises_only_what_works() {
        let (_, _, mut client) = ready(timing());
        client.send(DEVICE_INFO, &[]);
        let info = client.expect(10);
        let flags = Fields::new(&info).find_map(|field| match field.unwrap() {
            (17, Value::Varint(flags)) => Some(flags),
            _ => None,
        });
        assert_eq!(flags, Some(5));
        client.send(CONFIGURATION_REQUEST as u16, &[]);
        assert!(client.expect(CONFIGURATION_RESPONSE).is_empty());
    }

    #[test]
    fn full_runs_carry_every_frame_in_order() {
        let (voice, _, mut client) = ready(timing());
        full_run(&voice, &mut client, 40);
        full_run(&voice, &mut client, 3);
        assert_eq!(voice.status().run, 2);
    }

    #[test]
    fn frames_are_paced() {
        let mut slow = timing();
        let frame = Duration::from_millis(20);
        slow.frame = frame;
        let (voice, _, mut client) = ready(slow);
        voice.start(51).unwrap();
        accept(&mut client);
        let times: Vec<_> = (0..51)
            .map(|_| {
                client.expect(AUDIO);
                Instant::now()
            })
            .collect();
        let span = times[50] - times[0];
        assert!(span >= Duration::from_millis(950), "{span:?}");
        assert!(span <= Duration::from_millis(1350), "{span:?}");
        let short = times
            .windows(2)
            .filter(|pair| pair[1] - pair[0] < frame / 2)
            .count();
        assert!(short <= 10, "{short} frames came in a batch");
    }

    #[test]
    fn nothing_follows_stop_or_mute() {
        let (voice, _, mut client) = ready(timing());
        for _ in 0..3 {
            cut(&voice, &mut client, Voice::stop);
            for mute in [Mute::On, Mute::Unknown] {
                cut(&voice, &mut client, |voice| voice.set_mute(mute));
                assert!(voice.start(1).is_err());
                expect_silence(&mut client);
                voice.set_mute(Mute::Off);
            }
        }
        full_run(&voice, &mut client, 4);
    }

    #[test]
    fn start_is_refused_unless_unmuted_idle_and_subscribed() {
        let (voice, addr) = serve(timing());
        assert_eq!(voice.start(1), Err(Refused::MuteUnknown));
        voice.set_mute(Mute::On);
        assert_eq!(voice.start(1), Err(Refused::Muted));
        voice.set_mute(Mute::Off);
        assert_eq!(voice.start(1), Err(Refused::NoClient));
        assert_eq!(voice.start(0), Err(Refused::Length));
        assert_eq!(voice.start(MAX_FRAMES + 1), Err(Refused::Length));
        let mut client = connect(addr);
        subscribe(&mut client, 2);
        assert_eq!(voice.start(1), Err(Refused::NoClient));
        subscribe(&mut client, 1);
        voice.start(1).unwrap();
        assert_eq!(voice.start(1), Err(Refused::Busy));
    }

    #[test]
    fn stop_before_the_response_sends_no_audio() {
        let (voice, _, mut client) = ready(timing());
        voice.start(10).unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request());
        voice.stop();
        assert!(client.expect(RUN_REQUEST).is_empty());
        client.send(RUN_RESPONSE as u16, &[]);
        assert!(client.expect(RUN_REQUEST).is_empty());
        assert_eq!(voice.start(1), Err(Refused::Busy));
        expect_silence(&mut client);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");
        full_run(&voice, &mut client, 2);
    }

    #[test]
    fn refusal_and_udp_end_the_run() {
        let (voice, _, mut client) = ready(timing());
        voice.start(10).unwrap();
        client.expect(RUN_REQUEST);
        let error = Message::default().bool(2, true).into_bytes();
        client.send(RUN_RESPONSE as u16, &error);
        wait_phase(&voice, "idle");
        expect_silence(&mut client);

        voice.start(10).unwrap();
        client.expect(RUN_REQUEST);
        let udp = Message::default().uint(1, 4242).into_bytes();
        client.send(RUN_RESPONSE as u16, &udp);
        assert!(client.expect(RUN_REQUEST).is_empty());
        expect_silence(&mut client);
        assert_eq!(voice.status().sent, 0);
    }

    fn answer(client: &mut NoiseClient, port: u64, error: bool) {
        let response = Message::default().uint(1, port).bool(2, error);
        client.send(RUN_RESPONSE as u16, &response.into_bytes());
    }

    #[test]
    fn a_late_response_never_reaches_the_next_run() {
        let mut short = timing();
        short.drain = Duration::from_millis(300);
        let (voice, addr, mut client) = ready(short);
        voice.start(MAX_FRAMES).unwrap();
        client.expect(RUN_REQUEST);
        voice.stop();
        assert!(client.expect(RUN_REQUEST).is_empty());
        assert!(client.receive().is_none());
        wait_phase(&voice, "idle");
        assert_eq!(voice.start(1), Err(Refused::NoClient));

        let mut client = connect(addr);
        subscribe(&mut client, 4);
        expect_silence(&mut client);
        voice.start(MAX_FRAMES).unwrap();
        client.expect(RUN_REQUEST);
        client.send(SUBSCRIBE_REQUEST as u16, &[]);
        assert!(client.receive().is_none());
        assert!(!voice.status().subscribed);
        assert_eq!(voice.status().sent, 0);
    }

    #[test]
    fn a_run_that_ends_before_the_response_waits_for_it() {
        let (voice, _, mut client) = ready(timing());
        voice.start(MAX_FRAMES).unwrap();
        client.expect(RUN_REQUEST);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "draining");
        assert_eq!(voice.start(1), Err(Refused::Busy));
        answer(&mut client, 0, false);
        wait_phase(&voice, "idle");
        expect_silence(&mut client);
        full_run(&voice, &mut client, 2);

        voice.start(MAX_FRAMES).unwrap();
        client.expect(RUN_REQUEST);
        voice.stop();
        assert!(client.expect(RUN_REQUEST).is_empty());
        answer(&mut client, 0, true);
        wait_phase(&voice, "idle");
        full_run(&voice, &mut client, 2);
    }

    #[test]
    fn a_second_failed_response_ends_the_audio() {
        let (voice, _, mut client) = ready(timing());
        for (port, error) in [(0, true), (4242, false)] {
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            client.expect(AUDIO);
            answer(&mut client, port, error);
            wait_phase(&voice, "draining");
            while let (kind, _) = client.receive().unwrap()
                && kind != RUN_REQUEST
            {
                assert_eq!(kind, AUDIO);
            }
            expect_silence(&mut client);
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
        }
        full_run(&voice, &mut client, 2);
    }

    #[test]
    fn a_spoken_answer_is_reported_finished_once() {
        let (voice, _, mut client) = ready(timing());
        voice.start(2).unwrap();
        accept(&mut client);
        for _ in 0..3 {
            client.expect(AUDIO);
        }
        event(&mut client, EVENT_TTS_START);
        event(&mut client, EVENT_TTS_END);
        expect_silence(&mut client);
        event(&mut client, EVENT_RUN_END);
        assert!(client.expect(RESPONSE_FINISHED).is_empty());
        expect_silence(&mut client);
        full_run(&voice, &mut client, 2);
        expect_silence(&mut client);
    }

    #[test]
    fn a_muted_answer_is_reported_finished_before_the_next_run() {
        let (voice, _, mut client) = ready(timing());
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        event(&mut client, EVENT_TTS_START);
        wait_phase(&voice, "awaiting the end");
        voice.set_mute(Mute::On);
        while let (kind, _) = client.receive().unwrap()
            && kind != RUN_REQUEST
        {
            assert_eq!(kind, AUDIO);
        }
        expect_silence(&mut client);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");
        voice.set_mute(Mute::Off);
        voice.start(1).unwrap();
        assert!(client.expect(RESPONSE_FINISHED).is_empty());
        accept(&mut client);
    }

    #[test]
    fn a_lost_client_gets_no_late_answer_report() {
        let (voice, addr, mut client) = ready(timing());
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        event(&mut client, EVENT_TTS_START);
        wait_phase(&voice, "awaiting the end");
        drop(client);
        wait_phase(&voice, "idle");
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        expect_silence(&mut client);
        full_run(&voice, &mut client, 2);
    }

    #[test]
    fn events_end_the_audio() {
        let (voice, _, mut client) = ready(timing());
        for (kind, phase) in [
            (EVENT_STT_VAD_END, "awaiting the end"),
            (EVENT_STT_END, "awaiting the end"),
            (EVENT_RUN_END, "idle"),
            (EVENT_ERROR, "draining"),
        ] {
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            event(&mut client, 1);
            event(&mut client, 3);
            event(&mut client, 4711);
            for _ in 0..3 {
                client.expect(AUDIO);
            }
            event(&mut client, kind);
            wait_phase(&voice, phase);
            client.send(PING, &[]);
            let mut aborts = 0;
            loop {
                match client.receive().unwrap() {
                    (PONG, _) => break,
                    (RUN_REQUEST, _) => aborts += 1,
                    (AUDIO, _) => assert_eq!(aborts, 0),
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!(aborts, usize::from(kind == EVENT_ERROR));
            expect_silence(&mut client);
            if kind != EVENT_RUN_END {
                event(&mut client, EVENT_RUN_END);
            }
            wait_phase(&voice, "idle");
        }
    }

    #[test]
    fn missing_answers_time_out() {
        let mut short = timing();
        short.response = Duration::from_millis(100);
        short.end = Duration::from_millis(100);
        short.drain = Duration::from_millis(100);
        let (voice, addr, mut client) = ready(short);
        voice.start(1).unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request());
        assert!(client.expect(RUN_REQUEST).is_empty());
        assert!(client.receive().is_none());
        wait_phase(&voice, "idle");

        let mut client = connect(addr);
        subscribe(&mut client, 4);
        voice.start(1).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        assert_eq!(client.expect(AUDIO), [0x10, 1]);
        assert!(client.expect(RUN_REQUEST).is_empty());
        wait_phase(&voice, "idle");
        expect_silence(&mut client);
    }

    #[test]
    fn a_lost_connection_ends_the_run_for_good() {
        let (voice, addr, mut client) = ready(timing());
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        drop(client);
        wait_phase(&voice, "idle");
        assert_eq!(voice.start(1), Err(Refused::NoClient));

        let mut client = connect(addr);
        subscribe(&mut client, 4);
        expect_silence(&mut client);
        full_run(&voice, &mut client, 5);

        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.send(DISCONNECT, &[]);
        while client.receive().unwrap().0 != 6 {}
        assert!(client.receive().is_none());
        wait_phase(&voice, "idle");
        assert!(!voice.status().subscribed);
    }

    #[test]
    fn unsubscribe_ends_the_run() {
        let (voice, _, mut client) = ready(timing());
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        client.send(SUBSCRIBE_REQUEST as u16, &[]);
        client.send(PING, &[]);
        while client.receive().unwrap().0 != PONG {}
        expect_silence(&mut client);
        assert_eq!(voice.start(1), Err(Refused::NoClient));
    }

    #[test]
    fn a_second_subscriber_neither_gets_nor_takes_the_voice() {
        let (voice, addr, mut first) = ready(timing());
        for act in [Voice::stop, |voice: &Voice| voice.set_mute(Mute::On)] {
            let mut others: Vec<_> = (0..3).map(|_| connect(addr)).collect();
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut first);
            for other in &mut others {
                subscribe(other, 4);
                let seen = voice.status().sent;
                while voice.status().sent < seen + 10 {
                    assert!(audio(&first.expect(AUDIO)).is_some());
                }
            }
            act(&voice);
            let mut aborts = 0;
            while aborts == 0 {
                let (kind, payload) = first.receive().unwrap();
                aborts += u32::from(kind == RUN_REQUEST && payload.is_empty());
            }
            expect_silence(&mut first);
            event(&mut first, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            voice.set_mute(Mute::Off);
            others.iter_mut().for_each(expect_silence);
            drop(others.pop());
            full_run(&voice, &mut first, 5);
            others.iter_mut().for_each(expect_silence);
        }
    }

    #[test]
    fn a_refused_subscriber_is_not_promoted_later() {
        let (voice, addr, mut first) = ready(timing());
        let mut second = connect(addr);
        subscribe(&mut second, 4);
        sync(&mut first);
        sync(&mut first);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut first);
        first.expect(AUDIO);
        drop(first);
        wait_phase(&voice, "idle");
        assert_eq!(voice.start(1), Err(Refused::NoClient));
        expect_silence(&mut second);
        subscribe(&mut second, 4);
        expect_silence(&mut second);
        full_run(&voice, &mut second, 2);
    }

    #[test]
    fn a_dead_client_makes_room_without_its_run() {
        let mut short = timing();
        short.claim = Duration::from_millis(300);
        let (voice, addr, mut dead) = ready(short);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut dead);
        dead.answers_pings = false;
        let mut new = connect(addr);
        subscribe(&mut new, 4);
        assert_eq!(voice.status().phase, "streaming");
        while dead.receive().is_some() {}
        wait_phase(&voice, "idle");
        assert!(voice.status().subscribed);
        expect_silence(&mut new);
        full_run(&voice, &mut new, 5);
    }

    #[test]
    fn a_client_that_stops_reading_is_cut_off() {
        let mut fast = timing();
        fast.frame = Duration::from_micros(100);
        fast.lag = Duration::from_millis(200);
        fast.drain = Duration::from_millis(200);
        let (voice, addr, mut client) = ready(fast);
        client.limit_receive_buffer();
        let mut cut = false;
        for _ in 0..20 {
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            wait_phase(&voice, "streaming");
            let started = Instant::now();
            while voice.status().phase == "streaming" {
                thread::sleep(Duration::from_millis(5));
            }
            if voice.status().phase != "awaiting the end" {
                assert!(started.elapsed() < Duration::from_secs(5));
                cut = true;
                break;
            }
            while client.expect(AUDIO) != [0x10, 1] {}
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
        }
        assert!(cut);
        wait_phase(&voice, "idle");
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        full_run(&voice, &mut client, 2);
    }

    #[test]
    fn a_client_that_takes_audio_without_answering_is_cut_off() {
        let mut short = timing();
        short.answer = Duration::from_millis(150);
        let (voice, _, mut client) = ready(short);
        full_run(&voice, &mut client, 80);

        client.answers_pings = false;
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        let (mut frames, mut pings) = (0, 0);
        loop {
            match client.receive().unwrap() {
                (AUDIO, _) => frames += 1,
                (PING_REQUEST, _) => pings += 1,
                (RUN_REQUEST, payload) => break assert!(payload.is_empty()),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(pings, 1);
        assert_eq!(frames, voice.status().sent);
        assert!((1..=60).contains(&frames), "{frames}");
        expect_silence(&mut client);
        client.send(PONG as u16, &[]);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");
        client.answers_pings = true;
        full_run(&voice, &mut client, 80);
    }

    #[test]
    fn malformed_messages_close_the_connection() {
        let (voice, _, mut client) = ready(timing());
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.send(EVENT_RESPONSE as u16, &[0x0a, 5, 1]);
        while client.receive().is_some() {}
        wait_phase(&voice, "idle");
    }

    #[test]
    fn the_console_fails_closed() {
        let (voice, _, _client) = ready(timing());
        let run = |input: &str| console(&voice, &mut input.as_bytes());
        run("mute off\nstart 10\n");
        assert_eq!(voice.status().run, 1);
        assert_eq!(voice.status().mute, Mute::Unknown);
        run("start\nnonsense\nstart many\n");
        run(&format!("{}mute off\nstart\n", "x".repeat(64)));
        assert_eq!(voice.status().run, 1);
        assert_eq!(voice.status().mute, Mute::Unknown);
    }

    struct Scripted(Vec<Supply>);

    impl AudioSource for Scripted {
        fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
            frame.fill(7);
            self.0.pop().unwrap_or(Supply::End)
        }
    }

    #[test]
    fn a_source_may_wait_close_or_refuse() {
        let scripts = Mutex::new(vec![
            vec![Supply::Lost, Supply::Frame, Supply::Pending, Supply::Frame],
            vec![Supply::Frame, Supply::Pending, Supply::Pending],
        ]);
        let voice = Arc::new(Voice::with_source(
            timing(),
            Box::new(move |_| {
                let script = scripts.lock().unwrap().pop()?;
                Some(Box::new(Scripted(script)))
            }),
        ));
        let mut config = noise_config();
        config.voice = Some(Arc::clone(&voice));
        let mut client = connect(start(config));
        subscribe(&mut client, 4);
        voice.set_mute(Mute::Off);

        voice.start(1).unwrap();
        accept(&mut client);
        assert_eq!(audio(&client.expect(AUDIO)), Some(vec![7; FRAME_BYTES]));
        assert_eq!(client.expect(AUDIO), [0x10, 1]);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");

        voice.start(1).unwrap();
        accept(&mut client);
        for _ in 0..2 {
            assert_eq!(audio(&client.expect(AUDIO)), Some(vec![7; FRAME_BYTES]));
        }
        assert!(client.expect(RUN_REQUEST).is_empty());
        expect_silence(&mut client);
        assert_eq!(voice.status().sent, 2);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");

        assert_eq!(voice.start(1), Err(Refused::InputClosed));
        assert_eq!(voice.status().run, 2);
        assert_eq!(voice.status().phase, "idle");
    }

    #[cfg(feature = "simulated-peripherals")]
    fn counted(voice: &Voice) -> impl Fn() -> u64 + use<> {
        use std::sync::atomic::{AtomicU64, Ordering};

        let count = Arc::new(AtomicU64::new(0));
        let seen = Arc::clone(&count);
        assert!(voice.observe(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(!voice.observe(|| {}));
        move || count.swap(0, Ordering::SeqCst)
    }

    #[cfg(feature = "simulated-peripherals")]
    #[test]
    fn the_observer_is_told_about_every_transition_once() {
        let (voice, _, mut client) = ready(timing());
        let changes = counted(&voice);
        voice.set_mute(Mute::Off);
        assert_eq!(voice.status().mute, Mute::Off);
        assert_eq!(changes(), 0);

        full_run(&voice, &mut client, 3);
        assert_eq!(changes(), 5);
    }

    #[cfg(feature = "simulated-peripherals")]
    #[test]
    fn the_observer_is_told_about_every_closing_and_abort() {
        struct Open;
        impl Outlet for Open {
            fn writable(&self) -> io::Result<bool> {
                Ok(true)
            }

            fn send(&mut self, _: u32, _: &[u8]) -> io::Result<()> {
                Ok(())
            }
        }

        let voice = Arc::new(Voice::synthetic());
        voice.set_mute(Mute::Off);
        let link = voice.attach().unwrap();
        let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
        link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
        let changes = counted(&voice);
        let told = |phase| {
            assert_eq!((voice.status().phase, changes()), (phase, 1));
        };

        voice.start(900).unwrap();
        told("starting");
        voice.step(link.id, &mut Open).unwrap();
        told("requested");
        link.receive(RUN_RESPONSE, &[]).unwrap();
        told("streaming");
        voice.set_mute(Mute::On);
        told("aborting");
        voice.set_mute(Mute::Unknown);
        told("aborting");
        voice.step(link.id, &mut Open).unwrap();
        told("draining");
        drop(link);
        told("idle");
    }

    #[cfg(feature = "simulated-peripherals")]
    #[test]
    fn the_strictest_mute_counts_and_each_closing_is_seen() {
        let voice = Voice::synthetic();
        for (gate, switch, mute) in [
            (Mute::Off, Mute::Off, Mute::Off),
            (Mute::Off, Mute::Unknown, Mute::Unknown),
            (Mute::Unknown, Mute::Off, Mute::Unknown),
            (Mute::Off, Mute::On, Mute::On),
            (Mute::On, Mute::Off, Mute::On),
            (Mute::Unknown, Mute::On, Mute::On),
            (Mute::On, Mute::Unknown, Mute::On),
        ] {
            voice.set_mute(gate);
            voice.set_switch(switch);
            assert_eq!(voice.status().mute, mute, "{gate:?} {switch:?}");
        }
        voice.set_mute(Mute::Off);
        voice.set_switch(Mute::Off);
        let before = voice.status().closings;
        voice.set_switch(Mute::On);
        voice.set_mute(Mute::On);
        voice.set_switch(Mute::Off);
        assert_eq!(voice.status().closings, before + 1);
        voice.set_mute(Mute::Off);
        voice.set_mute(Mute::Unknown);
        voice.set_mute(Mute::Off);
        assert_eq!(voice.status().closings, before + 2);
    }

    #[cfg(feature = "announce")]
    mod answers {
        use super::*;
        use crate::speech::Completion;
        use std::sync::atomic::{AtomicU64, Ordering};

        const URL: &str = "http://127.0.0.1:8123/api/tts_proxy/token.wav";

        #[derive(Default)]
        struct Fake {
            calls: Mutex<Vec<String>>,
            done: Mutex<Option<Completion>>,
            refuse: Mutex<bool>,
            ids: AtomicU64,
        }

        impl Fake {
            fn finish(&self, played: bool) {
                self.done.lock().unwrap().take().unwrap().finish(played);
            }

            fn calls(&self) -> Vec<String> {
                mem::take(&mut self.calls.lock().unwrap())
            }
        }

        impl Speaker for Fake {
            fn speak(&self, urls: &[&str], _: Order, done: Completion) -> Result<u64, String> {
                self.calls.lock().unwrap().push(urls.join(" "));
                if *self.refuse.lock().unwrap() {
                    return Err("refused".into());
                }
                *self.done.lock().unwrap() = Some(done);
                Ok(self.ids.fetch_add(1, Ordering::SeqCst))
            }

            fn hush(&self, id: u64) {
                self.calls.lock().unwrap().push(format!("hush {id}"));
            }

            fn interrupt(&self) {
                self.calls.lock().unwrap().push("interrupt".into());
            }
        }

        fn speaking() -> (Arc<Voice>, Arc<Fake>, SocketAddr, NoiseClient) {
            let (voice, addr, client) = ready(timing());
            let fake = Arc::new(Fake::default());
            assert!(voice.set_speaker(Arc::clone(&fake) as Arc<dyn Speaker>));
            assert!(!voice.set_speaker(Arc::clone(&fake) as Arc<dyn Speaker>));
            (voice, fake, addr, client)
        }

        fn tts_end(client: &mut NoiseClient, name: &str, value: &[u8]) {
            let data = Message::default().string(1, name).bytes(2, value);
            let event = Message::default()
                .uint(1, EVENT_TTS_END)
                .bytes(2, &data.into_bytes());
            client.send(EVENT_RESPONSE as u16, &event.into_bytes());
        }

        fn asked(voice: &Voice, client: &mut NoiseClient) {
            voice.start(1).unwrap();
            accept(client);
            client.expect(AUDIO);
            client.expect(AUDIO);
            event(client, EVENT_TTS_START);
        }

        fn answered(voice: &Voice, client: &mut NoiseClient) {
            asked(voice, client);
            tts_end(client, "url", URL.as_bytes());
            event(client, EVENT_RUN_END);
            wait_phase(voice, "idle");
        }

        #[test]
        fn an_answer_is_reported_played_when_the_sound_has_ended() {
            let (voice, fake, _, mut client) = speaking();
            for early in [false, true] {
                asked(&voice, &mut client);
                tts_end(&mut client, "url", URL.as_bytes());
                expect_silence(&mut client);
                assert_eq!(fake.calls(), ["interrupt", URL]);
                if early {
                    fake.finish(true);
                    expect_silence(&mut client);
                }
                event(&mut client, EVENT_RUN_END);
                if !early {
                    expect_silence(&mut client);
                    fake.finish(true);
                }
                assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                expect_silence(&mut client);
            }
        }

        #[test]
        fn an_answer_that_fails_is_reported_not_played() {
            let (voice, fake, _, mut client) = speaking();
            answered(&voice, &mut client);
            expect_silence(&mut client);
            fake.finish(false);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            answered(&voice, &mut client);
            drop(fake.done.lock().unwrap().take());
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            for (name, value) in [("text", URL.as_bytes()), ("url", b""), ("url", b"\xff")] {
                fake.calls();
                asked(&voice, &mut client);
                tts_end(&mut client, name, value);
                event(&mut client, EVENT_RUN_END);
                assert!(client.expect(RESPONSE_FINISHED).is_empty());
                assert_eq!(fake.calls(), ["interrupt"]);
            }
            *fake.refuse.lock().unwrap() = true;
            answered(&voice, &mut client);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            expect_silence(&mut client);
        }

        #[test]
        fn stop_ends_the_answer_and_the_microphone_mute_does_not() {
            let (voice, fake, _, mut client) = speaking();
            answered(&voice, &mut client);
            fake.calls();
            voice.set_mute(Mute::On);
            expect_silence(&mut client);
            assert!(fake.calls().is_empty());
            voice.stop();
            assert_eq!(fake.calls(), ["hush 0"]);
            expect_silence(&mut client);
            fake.finish(false);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            voice.stop();
            assert!(fake.calls().is_empty());
            expect_silence(&mut client);
        }

        #[test]
        fn a_new_run_waits_until_the_answer_is_silent() {
            let (voice, fake, _, mut client) = speaking();
            answered(&voice, &mut client);
            fake.calls();
            voice.start(1).unwrap();
            assert_eq!(fake.calls(), ["interrupt"]);
            expect_silence(&mut client);
            fake.finish(false);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            accept(&mut client);
            client.expect(AUDIO);
            client.expect(AUDIO);
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
        }

        #[test]
        fn a_late_answer_of_a_stopped_run_is_not_played() {
            let (voice, fake, _, mut client) = speaking();
            asked(&voice, &mut client);
            wait_phase(&voice, "awaiting the end");
            sync(&mut client);
            voice.stop();
            assert!(client.expect(RUN_REQUEST).is_empty());
            fake.calls();
            tts_end(&mut client, "url", URL.as_bytes());
            expect_silence(&mut client);
            event(&mut client, EVENT_RUN_END);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            tts_end(&mut client, "url", URL.as_bytes());
            voice.start(1).unwrap();
            assert_eq!(client.expect(RUN_REQUEST), run_request());
            tts_end(&mut client, "url", URL.as_bytes());
            expect_silence(&mut client);
            assert_eq!(fake.calls(), ["interrupt"]);
        }

        #[test]
        fn an_error_ends_the_answer() {
            let (voice, fake, _, mut client) = speaking();
            asked(&voice, &mut client);
            tts_end(&mut client, "url", URL.as_bytes());
            event(&mut client, EVENT_ERROR);
            assert!(client.expect(RUN_REQUEST).is_empty());
            assert_eq!(fake.calls(), ["interrupt", URL, "hush 0"]);
            fake.finish(false);
            event(&mut client, EVENT_RUN_END);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
        }

        #[test]
        fn a_lost_client_ends_the_answer_and_the_next_one_hears_nothing_of_it() {
            let (voice, fake, addr, mut client) = speaking();
            answered(&voice, &mut client);
            expect_silence(&mut client);
            fake.calls();
            drop(client);
            let deadline = Instant::now() + Duration::from_secs(5);
            while voice.status().subscribed {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(fake.calls(), ["hush 0"]);
            let mut client = connect(addr);
            subscribe(&mut client, 4);
            fake.finish(true);
            expect_silence(&mut client);
            answered(&voice, &mut client);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            expect_silence(&mut client);
        }

        #[test]
        fn a_malformed_answer_closes_the_connection() {
            let (voice, fake, _, mut client) = speaking();
            asked(&voice, &mut client);
            fake.calls();
            let event = Message::default()
                .uint(1, EVENT_TTS_END)
                .bytes(2, &[0x0a, 0x7f]);
            client.send(EVENT_RESPONSE as u16, &event.into_bytes());
            wait_phase(&voice, "idle");
            assert!(fake.calls().is_empty());
        }

        fn announce(client: &mut NoiseClient, media: &str, before: &str, conversation: bool) {
            let request = Message::default()
                .string(1, media)
                .string(2, "secret words")
                .string(3, before)
                .bool(4, conversation);
            client.send(ANNOUNCE_REQUEST as u16, &request.into_bytes());
        }

        #[test]
        fn announcements_are_offered_only_with_an_output() {
            let (voice, _, mut client) = ready(timing());
            assert_eq!(voice.features(), 5);
            announce(&mut client, URL, "", false);
            expect_silence(&mut client);
            let (voice, _, _, mut client) = speaking();
            assert_eq!(voice.features(), 21);
            client.send(DEVICE_INFO, &[]);
            let info = client.expect(10);
            assert!(Fields::new(&info).any(|f| matches!(f, Ok((17, Value::Varint(21))))));
        }

        #[test]
        fn an_announcement_is_reported_once() {
            let (voice, fake, _, mut client) = speaking();
            announce(&mut client, URL, "", false);
            expect_silence(&mut client);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            announce(&mut client, URL, "http://127.0.0.1:8123/before", false);
            sync(&mut client);
            fake.finish(false);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            let both = format!("http://127.0.0.1:8123/before {URL}");
            assert_eq!(fake.calls(), [URL, &both]);
            announce(&mut client, URL, "", true);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            announce(&mut client, "", "", false);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            assert!(fake.calls().is_empty());
            *fake.refuse.lock().unwrap() = true;
            announce(&mut client, URL, "", false);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            expect_silence(&mut client);
            assert_eq!(voice.status().phase, "idle");
        }

        #[test]
        fn an_announcement_takes_the_report_of_the_answer_it_replaces() {
            let (voice, fake, _, mut client) = speaking();
            answered(&voice, &mut client);
            let answer = fake.done.lock().unwrap().take().unwrap();
            announce(&mut client, URL, "", false);
            sync(&mut client);
            answer.finish(false);
            expect_silence(&mut client);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            expect_silence(&mut client);
        }

        #[test]
        fn an_announcement_ends_an_open_run_and_a_new_run_ends_the_announcement() {
            let (voice, fake, _, mut client) = speaking();
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            client.expect(AUDIO);
            announce(&mut client, URL, "", false);
            while let (kind, _) = client.receive().unwrap()
                && kind != RUN_REQUEST
            {
                assert_eq!(kind, AUDIO);
            }
            assert!(!voice.listening());
            assert!(voice.lock().source.is_none());
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            assert_eq!(voice.status().phase, "draining");
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            announce(&mut client, URL, "", false);
            sync(&mut client);
            voice.start(1).unwrap();
            expect_silence(&mut client);
            fake.finish(false);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            accept(&mut client);
        }

        #[test]
        fn only_the_subscribed_client_can_announce() {
            let (_, fake, addr, _client) = speaking();
            let mut other = connect(addr);
            announce(&mut other, URL, "", false);
            assert!(other.expect(RESPONSE_FINISHED).is_empty());
            assert!(fake.calls().is_empty());
        }
    }
}
