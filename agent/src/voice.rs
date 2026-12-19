use crate::proto::{Fields, FrameError, Message, Value};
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
pub const CONFIGURATION_REQUEST: u32 = 121;
pub const CONFIGURATION_RESPONSE: u32 = 122;

const FEATURE_VOICE_ASSISTANT: u64 = 1;
const FEATURE_API_AUDIO: u64 = 4;
pub const FEATURES: u64 = FEATURE_VOICE_ASSISTANT | FEATURE_API_AUDIO;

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Capture {
    #[default]
    Waiting,
    Running,
    Over,
    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    Lost,
}

const PENDING_RETRY: Duration = Duration::from_millis(4);

pub trait AudioSource: Send {
    fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply;
    fn capture(&self) -> Capture;

    #[cfg(feature = "simulated-peripherals")]
    fn discard(&mut self);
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

    #[cfg(feature = "simulated-peripherals")]
    fn discard(&mut self) {}

    fn capture(&self) -> Capture {
        if self.frames > 0 {
            Capture::Running
        } else {
            Capture::Over
        }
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
    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    Outdated,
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
            Self::Signalling => f.write_str("the signalling is not verified"),
            Self::Outdated => f.write_str("the conditions changed since it was heard"),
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
    Aborting,
    Draining { deadline: Instant, heard: bool },
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting { .. } => "starting",
            Self::Requested { .. } => "requested",
            Self::Streaming { .. } => "streaming",
            Self::AwaitingEnd { .. } => "awaiting the end",
            Self::Aborting => "aborting",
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
    #[cfg_attr(not(feature = "simulated-peripherals"), allow(dead_code))]
    pub capture: Capture,
    pub run: u32,
    pub sent: u32,
    #[cfg(feature = "simulated-peripherals")]
    pub ready: bool,
    #[cfg(feature = "simulated-peripherals")]
    pub notice: bool,
}

#[cfg(feature = "simulated-peripherals")]
impl Status {
    pub fn wake(&self) -> bool {
        self.mute == Mute::Off && self.ready
    }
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
    pub silence: Duration,
    pub run: Duration,
    #[cfg(feature = "simulated-peripherals")]
    pub signal: Duration,
    #[cfg(feature = "simulated-peripherals")]
    pub fresh: Duration,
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
            silence: Duration::from_secs(90),
            run: Duration::from_secs(32),
            #[cfg(feature = "simulated-peripherals")]
            signal: Duration::from_millis(500),
            #[cfg(feature = "simulated-peripherals")]
            fresh: Duration::from_millis(250),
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

#[cfg(feature = "simulated-peripherals")]
struct Ring {
    ready: bool,
    since: Instant,
    checked: Option<Instant>,
}

struct Inner {
    next_id: u64,
    epoch: u64,
    phrase: Option<&'static str>,
    mute: Mute,
    switch: Option<Mute>,
    closings: u64,
    #[cfg(feature = "simulated-peripherals")]
    ring: Option<Ring>,
    #[cfg(feature = "simulated-peripherals")]
    notice: bool,
    owner: Option<Client>,
    waiting: Option<Waiting>,
    phase: Phase,
    source: Option<Box<dyn AudioSource>>,
    capture: Capture,
    responding: bool,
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
        self.capture = Capture::Waiting;
        self.phase = phase;
        eprintln!(
            "voice: run {} {}, {why}, {} frames sent",
            self.run,
            phase.name(),
            self.sent
        );
    }

    fn abort(&mut self, why: &str) {
        let phase = match self.phase {
            Phase::Idle | Phase::Aborting | Phase::Draining { .. } => return,
            Phase::Starting { .. } => Phase::Idle,
            _ => Phase::Aborting,
        };
        self.settle(phase, why);
        self.leave_notice();
    }

    fn follow_capture(&mut self) {
        let Some(source) = &self.source else {
            return;
        };
        let capture = match source.capture() {
            Capture::Over if self.unlit() => Capture::Running,
            capture => capture,
        };
        if capture == Capture::Lost {
            self.abort("the input closed");
        } else if capture != self.capture {
            self.capture = capture;
            if capture == Capture::Running {
                eprintln!("voice: run {} ready to speak", self.run);
            }
        }
    }

    #[cfg(not(feature = "simulated-peripherals"))]
    fn ring_ready(&self) -> bool {
        true
    }

    #[cfg(feature = "simulated-peripherals")]
    fn ring_ready(&self) -> bool {
        self.ring.as_ref().is_none_or(|ring| ring.ready)
    }

    #[cfg(not(feature = "simulated-peripherals"))]
    fn unlit(&self) -> bool {
        false
    }

    #[cfg(feature = "simulated-peripherals")]
    fn unlit(&self) -> bool {
        self.ring
            .as_ref()
            .is_some_and(|ring| ring.checked.is_none())
    }

    fn drop_run(&mut self, why: &str) {
        let ending = matches!(self.phase, Phase::Aborting | Phase::Draining { .. });
        if self.phase != Phase::Idle {
            self.settle(Phase::Idle, why);
            if !ending {
                self.leave_notice();
            }
        }
    }

    #[cfg(not(feature = "simulated-peripherals"))]
    fn leave_notice(&self) {}

    #[cfg(feature = "simulated-peripherals")]
    fn leave_notice(&mut self) {
        if self.ring.is_some() && self.sent > 0 {
            self.notice = true;
            eprintln!(
                "voice: run {} cancelled, Home Assistant may have acted on part of the request; check the result",
                self.run
            );
        }
    }

    #[cfg(feature = "simulated-peripherals")]
    fn capturing(&self) -> bool {
        matches!(
            self.phase,
            Phase::Starting { .. } | Phase::Requested { .. } | Phase::Streaming { .. }
        )
    }

    #[cfg(feature = "simulated-peripherals")]
    fn lose_ring(&mut self, why: &str) {
        if let Some(ring) = &mut self.ring {
            ring.ready = false;
        }
        self.epoch += 1;
        if self.capturing() {
            self.abort(why);
        }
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
    fn send_first(&mut self, kind: u32, payload: &[u8]) -> io::Result<()>;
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

    pub fn writable(deadline: Instant) -> Self {
        Self {
            until: Some(deadline),
            writable: true,
        }
    }

    pub fn or(self, other: Self) -> Self {
        Self {
            until: self.until.into_iter().chain(other.until).min(),
            writable: self.writable || other.writable,
        }
    }
}

type Reply = Option<(u32, Vec<u8>)>;

type Observer = Box<dyn Fn() + Send + Sync>;

type Seen = (Mute, u64, &'static str, Capture);

struct Locked<'a> {
    inner: MutexGuard<'a, Inner>,
    before: Seen,
    observer: Option<&'a Observer>,
}

impl Locked<'_> {
    fn seen(inner: &Inner) -> Seen {
        (
            inner.mute(),
            inner.closings,
            inner.phase.name(),
            inner.capture,
        )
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
                epoch: 0,
                phrase: None,
                mute: Mute::Unknown,
                switch: None,
                closings: 0,
                #[cfg(feature = "simulated-peripherals")]
                ring: None,
                #[cfg(feature = "simulated-peripherals")]
                notice: false,
                owner: None,
                waiting: None,
                phase: Phase::Idle,
                source: None,
                capture: Capture::Waiting,
                responding: false,
                unanswered: false,
                ended: false,
                probe: None,
                run: 0,
                sent: 0,
            }),
            observer: OnceLock::new(),
        }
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
            capture: inner.capture,
            run: inner.run,
            sent: inner.sent,
            #[cfg(feature = "simulated-peripherals")]
            ready: inner.ring_ready(),
            #[cfg(feature = "simulated-peripherals")]
            notice: inner.notice,
        }
    }

    pub fn start(&self, frames: u32) -> Result<(), Refused> {
        self.begin(self.lock(), frames, None)
    }

    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    pub fn listening(&self) -> Option<u64> {
        let inner = self.lock();
        let ready = inner.mute() == Mute::Off
            && inner.ring_ready()
            && inner.owner.is_some()
            && inner.waiting.is_none()
            && inner.phase == Phase::Idle
            && !inner.responding;
        ready.then_some(inner.epoch)
    }

    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    pub fn wake(&self, epoch: u64, phrase: &'static str) -> Result<(), Refused> {
        let inner = self.lock();
        if inner.epoch != epoch || inner.waiting.is_some() || inner.responding {
            return Err(Refused::Outdated);
        }
        self.begin(inner, MAX_FRAMES, Some(phrase))
    }

    fn begin(
        &self,
        mut inner: Locked<'_>,
        frames: u32,
        phrase: Option<&'static str>,
    ) -> Result<(), Refused> {
        match inner.mute() {
            Mute::Unknown => return Err(Refused::MuteUnknown),
            Mute::On => return Err(Refused::Muted),
            Mute::Off => {}
        }
        #[cfg(feature = "simulated-peripherals")]
        if !inner.ring_ready() {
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
        inner.epoch += 1;
        inner.phrase = phrase;
        inner.sent = 0;
        inner.source = Some(source);
        #[cfg(feature = "simulated-peripherals")]
        {
            inner.notice = false;
            if let Some(ring) = &mut inner.ring {
                ring.since = Instant::now();
                ring.checked = None;
            }
        }
        inner.phase = Phase::Starting {
            deadline: Instant::now() + self.timing.response,
        };
        inner.follow_capture();
        inner.wake();
        Ok(())
    }

    #[cfg(any(test, feature = "simulated-voice-input"))]
    pub fn captured(&self) {
        let mut inner = self.lock();
        let before = inner.phase.name();
        inner.follow_capture();
        if inner.phase.name() != before {
            inner.wake();
        }
    }

    pub fn stop(&self) {
        let mut inner = self.lock();
        inner.abort("stopped");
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
    pub fn set_ring(&self, ready: bool) {
        let mut inner = self.lock();
        let ring = inner.ring.get_or_insert_with(|| Ring {
            ready,
            since: Instant::now(),
            checked: None,
        });
        ring.ready = ready;
        if ready {
            inner.epoch += 1;
        } else {
            inner.lose_ring("the signalling failed");
            inner.wake();
        }
    }

    #[cfg(all(test, feature = "simulated-peripherals"))]
    pub fn is_drained(&self) -> bool {
        self.lock().source.is_none()
    }

    #[cfg(feature = "simulated-peripherals")]
    pub fn confirm(&self, run: u32, at: Instant) {
        let mut inner = self.lock();
        if inner.run != run || !inner.capturing() {
            return;
        }
        let now = Instant::now();
        let Some(ring) = inner.ring.as_mut().filter(|ring| ring.ready) else {
            return;
        };
        let first = ring.checked.is_none();
        let since = ring.since;
        if now >= ring.checked.unwrap_or(since) + self.timing.signal {
            inner.lose_ring("the ring was not confirmed in time");
        } else {
            ring.checked = Some(at.min(now));
            if first {
                if let Some(source) = &mut inner.source {
                    source.discard();
                }
                if let Phase::Streaming { started } = &mut inner.phase {
                    *started = now;
                }
                eprintln!(
                    "voice: run {run} blue written after {} ms, earlier audio discarded",
                    (now - since).as_millis()
                );
            }
        }
        inner.wake();
    }

    #[cfg(not(feature = "simulated-peripherals"))]
    fn watch(&self, _: &mut Inner) -> Wait {
        Wait::default()
    }

    #[cfg(feature = "simulated-peripherals")]
    fn watch(&self, inner: &mut Inner) -> Wait {
        let Some(limit) = inner
            .ring
            .as_ref()
            .filter(|_| inner.capturing())
            .map(|ring| ring.checked.unwrap_or(ring.since) + self.timing.signal)
        else {
            return Wait::default();
        };
        if Instant::now() < limit {
            return Wait::until(limit);
        }
        inner.lose_ring("the ring was not confirmed in time");
        Wait::default()
    }

    #[cfg(not(feature = "simulated-peripherals"))]
    fn unconfirmed(&self, _: &Inner, _: Instant) -> Option<Instant> {
        None
    }

    #[cfg(feature = "simulated-peripherals")]
    fn unconfirmed(&self, inner: &Inner, now: Instant) -> Option<Instant> {
        let ring = inner.ring.as_ref()?;
        match ring.checked {
            Some(checked) if now < checked + self.timing.fresh => None,
            checked => Some(checked.unwrap_or(ring.since) + self.timing.signal),
        }
    }

    fn change_mute(&self, change: impl FnOnce(&mut Inner)) {
        let mut inner = self.lock();
        let before = inner.mute();
        change(&mut inner);
        if inner.mute() != before {
            inner.epoch += 1;
        }
        if inner.mute() != Mute::Off {
            if before == Mute::Off {
                inner.closings += 1;
            }
            inner.abort("muted");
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
        inner.probe = None;
        eprintln!("voice: client gone, {why}");
        inner.epoch += 1;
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
            inner.epoch += 1;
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
            Phase::Requested { .. } | Phase::Aborting | Phase::Draining { .. }
                if answered && error =>
            {
                inner.settle(Phase::Idle, "refused by the client");
            }
            Phase::Requested { .. } if port != 0 => {
                inner.abort("the client wants UDP audio");
            }
            Phase::Requested { .. } => {
                inner.probe.take_if(|probe| !probe.sent);
                inner.phase = Phase::Streaming {
                    started: Instant::now(),
                };
                eprintln!("voice: run {} streaming", inner.run);
            }
            Phase::Streaming { .. } | Phase::AwaitingEnd { .. } if error || port != 0 => {
                inner.abort("the client took its answer back");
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
            if matches!(inner.phase, Phase::Draining { heard: false, .. }) {
                inner.phase = Phase::Draining {
                    deadline: Instant::now() + self.timing.drain,
                    heard: true,
                };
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
            #[cfg(feature = "simulated-peripherals")]
            if inner.ring.is_some()
                && matches!(inner.phase, Phase::Aborting | Phase::Draining { .. })
            {
                eprintln!("voice: run {} late answer dropped, not played", inner.run);
            }
        }
        match (kind, inner.phase) {
            (EVENT_RUN_END, _) if !inner.unanswered => {
                inner.settle(Phase::Idle, "ended by the client");
            }
            (EVENT_RUN_END, phase) => {
                inner.ended = true;
                if !matches!(phase, Phase::Draining { .. }) {
                    let drain = Phase::Draining {
                        deadline: Instant::now() + self.timing.drain,
                        heard: true,
                    };
                    inner.settle(drain, "ended before the response");
                }
            }
            (EVENT_ERROR, _) => inner.abort("the client reported an error"),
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
    }

    pub fn step(&self, id: u64, outlet: &mut dyn Outlet) -> io::Result<Wait> {
        let mut inner = self.lock();
        if !inner.owned_by(id) {
            return Ok(Wait::default());
        }
        let watched = self.watch(&mut inner);
        let alive = self.probe(&mut inner, outlet)?;
        let wait = self.advance(&mut inner, outlet)?;
        Ok(wait.or(alive).or(watched))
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
            inner.abort("the client does not answer");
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
            inner.follow_capture();
            if inner.responding
                && matches!(inner.phase, Phase::Idle | Phase::Starting { .. })
                && outlet.writable()?
            {
                outlet.send(RESPONSE_FINISHED, &[])?;
                inner.responding = false;
                eprintln!("voice: answer reported as not played");
            }
            match inner.phase {
                Phase::Idle if inner.responding => {
                    return Ok(Wait::writable(now + self.timing.drain));
                }
                Phase::Idle => return Ok(Wait::default()),
                Phase::Starting { deadline } if now >= deadline => {
                    inner.settle(Phase::Idle, "the request could not be sent");
                }
                Phase::Starting { deadline } => {
                    if inner.responding || !outlet.writable()? {
                        return Ok(Wait::writable(deadline.min(now + self.timing.frame)));
                    }
                    outlet.send(RUN_REQUEST, &run_request(inner.phrase))?;
                    inner.unanswered = true;
                    inner.ended = false;
                    inner.phase = Phase::Requested {
                        deadline: now + self.timing.response,
                    };
                    eprintln!("voice: run {} requested", inner.run);
                }
                Phase::Requested { deadline } if now >= deadline => {
                    inner.abort("no response from the client");
                }
                Phase::AwaitingEnd { deadline } if now >= deadline => {
                    inner.abort("no end from the client");
                }
                Phase::Requested { deadline } => {
                    return Ok(Wait::until(deadline.min(now + self.timing.frame)));
                }
                Phase::AwaitingEnd { deadline } => {
                    return Ok(Wait::until(deadline));
                }
                Phase::Streaming { started } => {
                    let due = started + self.timing.frame * inner.sent;
                    if now < due {
                        return Ok(Wait::until(due));
                    }
                    if now >= started + self.timing.run {
                        inner.abort("the run is too long");
                        continue;
                    }
                    if now - due > self.timing.lag {
                        inner.abort("the connection is too slow");
                        continue;
                    }
                    if let Some(limit) = self.unconfirmed(inner, now) {
                        return Ok(Wait::until(limit));
                    }
                    if !outlet.writable()? {
                        return Ok(Wait::writable(due + self.timing.lag));
                    }
                    let mut frame = [0u8; FRAME_BYTES];
                    let read = inner
                        .source
                        .as_mut()
                        .map_or(Supply::End, |source| source.read(&mut frame));
                    let message = match read {
                        Supply::Frame => Message::default().bytes(1, &frame).into_bytes(),
                        Supply::Pending => return Ok(Wait::until(now + PENDING_RETRY)),
                        Supply::Lost => {
                            inner.abort("the input closed");
                            continue;
                        }
                        Supply::End => Message::default().bool(2, true).into_bytes(),
                    };
                    #[cfg(feature = "simulated-peripherals")]
                    if self.unconfirmed(inner, Instant::now()).is_some() {
                        inner.lose_ring("ring confirmation expired during input");
                        continue;
                    }
                    outlet.send(AUDIO, &message)?;
                    if matches!(read, Supply::Frame) {
                        inner.sent += 1;
                        return Ok(Wait::until(started + self.timing.frame * inner.sent));
                    }
                    let deadline = now + self.timing.end;
                    inner.settle(Phase::AwaitingEnd { deadline }, "the source is empty");
                }
                Phase::Aborting => {
                    outlet.send_first(RUN_REQUEST, &[])?;
                    let heard = inner.unanswered;
                    if !heard {
                        inner.probe.take_if(|probe| probe.answered);
                        let probe = inner.probe.get_or_insert(Probe {
                            since: now,
                            sent: false,
                            answered: false,
                        });
                        if !probe.sent {
                            outlet.send(PING_REQUEST, &[])?;
                            probe.sent = true;
                        }
                    }
                    let wait = if heard {
                        self.timing.drain
                    } else {
                        self.timing.silence
                    };
                    inner.phase = Phase::Draining {
                        deadline: now + wait,
                        heard,
                    };
                }
                Phase::Draining { deadline, heard } if now >= deadline => {
                    if inner.unanswered || !heard {
                        return Err(io::Error::new(
                            ErrorKind::TimedOut,
                            if heard {
                                "no response to the voice request"
                            } else {
                                "no answer since the voice stop"
                            },
                        ));
                    }
                    inner.settle(Phase::Idle, "no end after the stop");
                }
                Phase::Draining { deadline, .. } => return Ok(Wait::until(deadline)),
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
    waker: Arc<UnixStream>,
}

impl Link<'_> {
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
                Ok(None)
            }
            PING_RESPONSE => {
                self.voice.pong(self.id);
                Ok(None)
            }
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

fn malformed(error: FrameError) -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        format!("malformed voice message: {error:?}"),
    )
}

fn run_request(phrase: Option<&str>) -> Vec<u8> {
    let audio_settings = Message::default().float(3, 1.0).into_bytes();
    let request = Message::default()
        .bool(1, true)
        .uint(3, REQUEST_USE_VAD)
        .bytes(4, &audio_settings);
    match phrase {
        Some(phrase) => request.string(5, phrase),
        None => request,
    }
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
        tests::{
            KEY, NoiseClient, identity, noise_config, start, start_counted, wait_for_free_slots,
        },
    };
    use std::{collections::HashSet, net::SocketAddr, sync::atomic::AtomicUsize, thread};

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
            silence: Duration::from_secs(5),
            run: Duration::from_secs(30),
            #[cfg(feature = "simulated-peripherals")]
            signal: Duration::from_millis(500),
            #[cfg(feature = "simulated-peripherals")]
            fresh: Duration::from_millis(250),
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
        assert_eq!(client.expect(RUN_REQUEST), run_request(None));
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

    fn stalling(
        write_timeout: Duration,
        timing: Timing,
    ) -> (Arc<Voice>, SocketAddr, Arc<AtomicUsize>) {
        let voice = Arc::new(Voice::with_timing(timing));
        let mut config = noise_config();
        config.write_timeout = write_timeout;
        config.voice = Some(Arc::clone(&voice));
        let (addr, clients) = start_counted(config);
        voice.set_mute(Mute::Off);
        (voice, addr, clients)
    }

    fn stall(voice: &Voice, addr: SocketAddr) -> NoiseClient {
        let mut client = connect(addr);
        client.limit_receive_buffer();
        subscribe(&mut client, 4);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        wait_phase(voice, "streaming");
        client
    }

    fn wait_full(voice: &Voice) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sent = 0;
        loop {
            thread::sleep(Duration::from_millis(100));
            let now = voice.status().sent;
            if now == sent && now > 0 {
                return;
            }
            assert!(Instant::now() < deadline);
            sent = now;
        }
    }

    fn check_cut(voice: &Voice) -> u32 {
        wait_phase(voice, "draining");
        assert!(voice.lock().source.is_none());
        assert_eq!(voice.start(1), Err(Refused::Busy));
        voice.status().sent
    }

    #[test]
    fn a_stalled_client_gets_the_stop_first_and_stays_connected() {
        type Act = Option<fn(&Voice)>;
        let long = Duration::from_secs(5);
        let short = Duration::from_millis(300);
        let cases: [(Duration, Duration, Duration, Act); 4] = [
            (Duration::from_millis(5), short, long, None),
            (Duration::from_micros(100), long, short, None),
            (Duration::from_micros(100), long, long, Some(Voice::stop)),
            (
                Duration::from_micros(100),
                long,
                long,
                Some(|voice| voice.set_mute(Mute::On)),
            ),
        ];
        for (frame, answer, lag, act) in cases {
            let mut quick = timing();
            (quick.frame, quick.answer, quick.lag) = (frame, answer, lag);
            quick.drain = Duration::from_millis(200);
            quick.silence = Duration::from_secs(10);
            let (voice, addr, _) = stalling(long, quick);
            let mut client = stall(&voice, addr);
            if let Some(act) = act {
                wait_full(&voice);
                let asked = Instant::now();
                act(&voice);
                assert!(voice.lock().source.is_none());
                wait_phase(&voice, "draining");
                assert!(asked.elapsed() < Duration::from_secs(1));
                voice.set_mute(Mute::Off);
            }
            let sent = check_cut(&voice);
            thread::sleep(Duration::from_millis(600));
            assert_eq!(check_cut(&voice), sent);

            let wanted = expected(sent);
            let mut received = Vec::new();
            loop {
                match client.receive().expect("the connection stays open") {
                    (AUDIO, payload) => received.push(audio(&payload).unwrap()),
                    (RUN_REQUEST, payload) => break assert!(payload.is_empty()),
                    other => panic!("{other:?}"),
                }
            }
            assert!(received == wanted, "{} != {sent}", received.len());
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
            full_run(&voice, &mut client, 5);
            assert!(voice.status().subscribed);
        }
    }

    #[test]
    fn a_ping_that_was_never_sent_does_not_cut_the_next_run() {
        let mut quick = timing();
        quick.frame = Duration::from_micros(100);
        quick.answer = Duration::from_secs(1);
        let (voice, addr, _) = stalling(Duration::from_secs(60), quick);
        let mut client = stall(&voice, addr);
        wait_full(&voice);
        client.send(PONG as u16, &[]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while voice.lock().probe.as_ref().unwrap().sent {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");
        let sent = voice.status().sent;
        assert!(sent < MAX_FRAMES);
        for _ in 0..sent {
            client.expect(AUDIO);
        }
        thread::sleep(Duration::from_millis(1100));
        expect_silence(&mut client);
        full_run(&voice, &mut client, 5);
    }

    #[test]
    fn a_stop_waits_for_the_client_even_after_an_answered_ping() {
        let mut quick = timing();
        quick.probe = Duration::from_secs(60);
        quick.drain = Duration::from_millis(200);
        let (voice, _, mut client) = ready(quick);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !voice.lock().probe.as_ref().is_some_and(|p| p.answered) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        voice.stop();
        check_cut(&voice);
        thread::sleep(Duration::from_millis(600));
        let sent = check_cut(&voice);
        for _ in 1..sent {
            client.expect(AUDIO);
        }
        assert!(client.expect(RUN_REQUEST).is_empty());
        sync(&mut client);
        wait_phase(&voice, "idle");
        full_run(&voice, &mut client, 5);
    }

    #[test]
    fn a_stalled_client_that_never_comes_back_is_closed() {
        let mut quick = timing();
        quick.frame = Duration::from_micros(100);
        quick.lag = Duration::from_millis(200);
        quick.silence = Duration::from_millis(500);
        let (voice, addr, clients) = stalling(Duration::from_secs(60), quick);
        let stalled = stall(&voice, addr);
        wait_for_free_slots(&clients);
        assert!(!voice.status().subscribed);
        assert_eq!(voice.status().phase, "idle");
        assert!(voice.lock().source.is_none());
        drop(stalled);
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        full_run(&voice, &mut client, 2);
    }

    #[test]
    fn a_stalled_client_that_is_lost_frees_the_voice() {
        let mut quick = timing();
        quick.frame = Duration::from_micros(100);
        quick.lag = Duration::from_millis(200);
        quick.silence = Duration::from_secs(60);
        let (voice, addr, clients) = stalling(Duration::from_secs(60), quick);
        for cut_first in [false, true] {
            let client = stall(&voice, addr);
            if cut_first {
                check_cut(&voice);
            }
            drop(client);
            wait_for_free_slots(&clients);
            assert!(!voice.status().subscribed);
            assert_eq!(voice.status().phase, "idle");
        }
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        full_run(&voice, &mut client, 2);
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
    fn a_wake_word_starts_one_run_under_the_conditions_it_was_heard_in() {
        const PHRASE: &str = "Okay Nabu";
        let (voice, addr) = serve(timing());
        assert_eq!(voice.listening(), None);
        voice.set_mute(Mute::Off);
        assert_eq!(voice.listening(), None);
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        for mute in [Mute::On, Mute::Unknown] {
            let heard = voice.listening().unwrap();
            voice.set_mute(mute);
            assert_eq!(voice.listening(), None);
            assert_eq!(voice.wake(heard, PHRASE), Err(Refused::Outdated));
            voice.set_mute(Mute::Off);
            assert_eq!(voice.wake(heard, PHRASE), Err(Refused::Outdated));
        }

        let heard = voice.listening().unwrap();
        client.send(SUBSCRIBE_REQUEST as u16, &[]);
        sync(&mut client);
        assert_eq!(voice.listening(), None);
        subscribe(&mut client, 4);
        assert_eq!(voice.wake(heard, PHRASE), Err(Refused::Outdated));

        let heard = voice.listening().unwrap();
        voice.set_mute(Mute::Off);
        assert_eq!(voice.wake(heard, PHRASE), Ok(()));
        assert_eq!(voice.listening(), None);
        assert_eq!(voice.wake(heard, PHRASE), Err(Refused::Outdated));
        assert_eq!(client.expect(RUN_REQUEST), run_request(Some(PHRASE)));
        answer(&mut client, 0, true);
        wait_phase(&voice, "idle");
        assert_eq!(voice.wake(heard, PHRASE), Err(Refused::Outdated));
        assert!(voice.listening().is_some());

        let heard = voice.listening().unwrap();
        voice.start(1).unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request(None));
        assert_eq!(voice.wake(heard, PHRASE), Err(Refused::Outdated));
        assert_eq!(voice.status().run, 2);
    }

    #[test]
    fn stop_before_the_response_sends_no_audio() {
        let (voice, _, mut client) = ready(timing());
        voice.start(10).unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request(None));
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
        assert_eq!(client.expect(RUN_REQUEST), run_request(None));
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
        sync(&mut client);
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
        fast.claim = Duration::from_millis(500);
        fast.silence = Duration::from_secs(60);
        let (voice, addr, _) = stalling(Duration::from_secs(60), fast);
        let started = Instant::now();
        let dead = stall(&voice, addr);
        let sent = check_cut(&voice);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(sent < MAX_FRAMES);

        let mut client = connect(addr);
        subscribe(&mut client, 4);
        assert_eq!(check_cut(&voice), sent);
        wait_phase(&voice, "idle");
        assert!(voice.status().subscribed);
        expect_silence(&mut client);
        full_run(&voice, &mut client, 2);
        drop(dead);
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
    fn the_run_is_released_before_the_socket_closes() {
        let (voice, addr, mut client) = ready(timing());
        let mut tries = 0;
        let inner = loop {
            thread::sleep(Duration::from_millis(50));
            let inner = voice.lock();
            client.send(DISCONNECT, &[]);
            if !client.is_quiet(Duration::from_secs(1)) {
                break inner;
            }
            drop(inner);
            while client.receive().is_some() {}
            tries += 1;
            assert!(tries < 10);
            client = connect(addr);
            subscribe(&mut client, 4);
        };
        client.expect(6);
        assert!(client.is_quiet(Duration::from_millis(300)));
        drop(inner);
        assert!(client.receive().is_none());
        assert!(!voice.status().subscribed);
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

        #[cfg(feature = "simulated-peripherals")]
        fn discard(&mut self) {}

        fn capture(&self) -> Capture {
            Capture::Running
        }
    }

    struct Losing(Arc<Mutex<Capture>>);

    impl AudioSource for Losing {
        fn read(&mut self, _: &mut [u8; FRAME_BYTES]) -> Supply {
            panic!("read before the response");
        }

        fn capture(&self) -> Capture {
            *self.0.lock().unwrap()
        }

        #[cfg(feature = "simulated-peripherals")]
        fn discard(&mut self) {}
    }

    fn losing() -> (Arc<Voice>, SocketAddr, NoiseClient, Arc<Mutex<Capture>>) {
        let capture = Arc::new(Mutex::new(Capture::Waiting));
        let source = Arc::clone(&capture);
        let voice = Arc::new(Voice::with_source(
            timing(),
            Box::new(move |_| Some(Box::new(Losing(Arc::clone(&source))))),
        ));
        let mut config = noise_config();
        config.voice = Some(Arc::clone(&voice));
        let addr = start(config);
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        voice.set_mute(Mute::Off);
        (voice, addr, client, capture)
    }

    #[test]
    fn an_input_lost_before_the_response_ends_the_run_by_itself() {
        let (voice, _, mut client, capture) = losing();
        voice.start(10).unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request(None));
        assert_eq!(voice.status().capture, Capture::Waiting);
        *capture.lock().unwrap() = Capture::Lost;
        assert!(client.expect(RUN_REQUEST).is_empty());
        assert!(voice.lock().source.is_none());
        client.send(RUN_RESPONSE as u16, &[]);
        assert!(client.expect(RUN_REQUEST).is_empty());
        expect_silence(&mut client);
        assert_eq!(voice.status().sent, 0);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");
    }

    #[test]
    fn the_capture_is_followed_and_forgotten_with_its_run() {
        let (voice, _, mut client, capture) = losing();
        voice.start(10).unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request(None));
        for seen in [Capture::Running, Capture::Over, Capture::Running] {
            *capture.lock().unwrap() = seen;
            voice.captured();
            assert_eq!(voice.status().capture, seen);
        }
        voice.stop();
        assert_eq!(voice.status().capture, Capture::Waiting);
        voice.captured();
        assert_eq!(voice.status().capture, Capture::Waiting);
        assert!(client.expect(RUN_REQUEST).is_empty());
        client.send(RUN_RESPONSE as u16, &[]);
        assert!(client.expect(RUN_REQUEST).is_empty());
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");

        voice.start(10).unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request(None));
        *capture.lock().unwrap() = Capture::Lost;
        voice.captured();
        assert_ne!(voice.status().phase, "requested");
        assert!(voice.lock().source.is_none());
    }

    #[test]
    fn a_wake_word_starts_nothing_while_an_aborted_run_is_unanswered() {
        let (voice, _, mut client) = ready(timing());
        let heard = voice.listening().unwrap();
        voice.wake(heard, "Okay Nabu").unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request(Some("Okay Nabu")));
        voice.stop();
        assert!(client.expect(RUN_REQUEST).is_empty());
        wait_phase(&voice, "draining");
        for _ in 0..2 {
            assert_eq!(voice.listening(), None);
            assert_eq!(voice.wake(heard, "Okay Nabu"), Err(Refused::Outdated));
            assert_eq!(voice.wake(heard + 1, "Okay Nabu"), Err(Refused::Busy));
            assert!(voice.lock().source.is_none());
            client.send(RUN_RESPONSE as u16, &[]);
            assert!(client.expect(RUN_REQUEST).is_empty());
        }
        assert_eq!((voice.status().run, voice.status().sent), (1, 0));
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");
        expect_silence(&mut client);
        assert_eq!(voice.status().run, 1);
        assert_eq!(voice.wake(heard, "Okay Nabu"), Err(Refused::Outdated));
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
    mod ring {
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn with_ring(timing: Timing) -> (Arc<Voice>, SocketAddr, NoiseClient) {
            let (voice, addr, client) = ready(timing);
            voice.set_ring(true);
            (voice, addr, client)
        }

        fn confirm(voice: &Voice) {
            voice.confirm(voice.status().run, Instant::now());
        }

        fn wait_not(voice: &Voice, phase: &str) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while voice.status().phase == phase {
                assert!(Instant::now() < deadline, "{}", voice.status());
                thread::sleep(Duration::from_millis(1));
            }
        }

        #[test]
        fn a_start_needs_a_verified_ring() {
            let (voice, _, mut client) = ready(timing());
            voice.set_ring(false);
            assert_eq!(voice.start(1), Err(Refused::Signalling));
            voice.set_mute(Mute::On);
            assert_eq!(voice.start(1), Err(Refused::Muted));
            voice.set_mute(Mute::Unknown);
            assert_eq!(voice.start(1), Err(Refused::MuteUnknown));
            voice.set_ring(true);
            assert_eq!(voice.start(1), Err(Refused::MuteUnknown));
            voice.set_mute(Mute::Off);
            voice.start(1).unwrap();
            accept(&mut client);
        }

        #[test]
        fn a_word_heard_before_a_fault_starts_nothing_after_it() {
            let (voice, _, mut client) = with_ring(timing());
            let heard = voice.listening().unwrap();
            voice.set_ring(false);
            assert_eq!(voice.listening(), None);
            assert!(voice.wake(heard, "Okay Nabu").is_err());
            voice.set_ring(true);
            assert_eq!(voice.wake(heard, "Okay Nabu"), Err(Refused::Outdated));
            for mute in [Mute::Unknown, Mute::On] {
                let heard = voice.listening().unwrap();
                voice.set_switch(mute);
                assert_eq!(voice.listening(), None);
                assert!(voice.wake(heard, "Okay Nabu").is_err());
                voice.set_switch(Mute::Off);
                assert_eq!(voice.wake(heard, "Okay Nabu"), Err(Refused::Outdated));
            }
            assert_eq!(voice.status().run, 0);
            let heard = voice.listening().unwrap();
            voice.wake(heard, "Okay Nabu").unwrap();
            assert_eq!(client.expect(RUN_REQUEST), run_request(Some("Okay Nabu")));
            answer(&mut client, 0, false);
            wait_phase(&voice, "streaming");
            assert_eq!(voice.status().sent, 0);
            confirm(&voice);
            assert!(audio(&client.expect(AUDIO)).is_some());
            voice.set_ring(false);
            voice.set_ring(true);
            assert_eq!(voice.listening(), None);
        }

        #[test]
        fn no_frame_leaves_before_the_blue_is_written() {
            let (voice, _, mut client) = with_ring(timing());
            let started = Instant::now();
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            wait_phase(&voice, "streaming");
            assert!(voice.status().sent == 0);
            wait_not(&voice, "streaming");
            assert!(started.elapsed() >= Duration::from_millis(500));
            let status = voice.status();
            assert_eq!(
                (status.sent, status.ready, status.notice),
                (0, false, false)
            );
            assert!(voice.lock().source.is_none());
            assert_eq!(client.expect(RUN_REQUEST), []);
            confirm(&voice);
            expect_silence(&mut client);
            assert_eq!(voice.start(1), Err(Refused::Signalling));
        }

        struct Delayed(Synthetic, bool);
        impl AudioSource for Delayed {
            fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
                if self.1 && self.0.frames > 0 {
                    return self.0.read(frame);
                }
                thread::sleep(Duration::from_millis(310));
                self.0.read(frame)
            }

            fn discard(&mut self) {}

            fn capture(&self) -> Capture {
                Capture::Running
            }
        }

        #[test]
        fn delayed_read_must_not_send_after_ring_check_expires() {
            late_check(false)
        }

        #[test]
        fn delayed_end_must_not_send_after_ring_check_expires() {
            late_check(true)
        }

        fn late_check(end: bool) {
            let voice = Arc::new(Voice::with_source(
                timing(),
                Box::new(move |frames| Some(Box::new(Delayed(Synthetic::new(frames), end)))),
            ));
            let mut config = noise_config();
            config.voice = Some(Arc::clone(&voice));
            let mut client = connect(start(config));
            subscribe(&mut client, 4);
            voice.set_mute(Mute::Off);
            voice.set_ring(true);
            voice.start(1).unwrap();
            accept(&mut client);
            wait_phase(&voice, "streaming");
            let checked = Instant::now();
            confirm(&voice);
            if end {
                assert!(audio(&client.expect(AUDIO)).is_some());
            }
            let (kind, payload) = client.receive().unwrap();
            eprintln!(
                "received kind={kind}, bytes={} after {:?}",
                payload.len(),
                checked.elapsed()
            );
            assert_eq!(kind, RUN_REQUEST);
            assert!(payload.is_empty());
            wait_not(&voice, "streaming");
            let status = voice.status();
            eprintln!("after {:?} sent={}", checked.elapsed(), status.sent);
            assert_eq!(status.sent, u32::from(end));
        }

        struct Discarding(Synthetic, Arc<AtomicUsize>);

        impl AudioSource for Discarding {
            fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
                self.0.read(frame)
            }

            fn discard(&mut self) {
                self.1.fetch_add(1, Ordering::SeqCst);
            }

            fn capture(&self) -> Capture {
                self.0.capture()
            }
        }

        #[test]
        fn the_first_confirmation_discards_the_earlier_audio_once() {
            let discarded = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&discarded);
            let voice = Arc::new(Voice::with_source(
                timing(),
                Box::new(move |frames| {
                    Some(Box::new(Discarding(
                        Synthetic::new(frames),
                        Arc::clone(&count),
                    )))
                }),
            ));
            let mut config = noise_config();
            config.voice = Some(Arc::clone(&voice));
            let mut client = connect(start(config));
            subscribe(&mut client, 4);
            voice.set_mute(Mute::Off);
            voice.set_ring(true);
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            wait_phase(&voice, "streaming");
            thread::sleep(Duration::from_millis(100));
            assert_eq!(voice.status().sent, 0);
            assert_eq!(discarded.load(Ordering::SeqCst), 0);
            voice.confirm(voice.status().run + 1, Instant::now());
            assert_eq!(discarded.load(Ordering::SeqCst), 0);
            for _ in 0..3 {
                confirm(&voice);
            }
            assert_eq!(discarded.load(Ordering::SeqCst), 1);
            assert!(audio(&client.expect(AUDIO)).is_some());
        }

        #[test]
        fn frames_stop_when_the_last_check_is_too_old() {
            let (voice, _, mut client) = with_ring(timing());
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            wait_phase(&voice, "streaming");
            let checked = Instant::now();
            confirm(&voice);
            while checked.elapsed() < Duration::from_millis(300) {
                thread::sleep(Duration::from_millis(1));
            }
            let sent = voice.status().sent;
            assert!((1..=51).contains(&sent), "{sent}");
            wait_not(&voice, "streaming");
            assert!(checked.elapsed() >= Duration::from_millis(500));
            let status = voice.status();
            assert_eq!((status.sent, status.notice), (sent, true));
            assert!(voice.lock().source.is_none());
        }

        #[test]
        fn a_checked_run_is_complete() {
            let (voice, _, mut client) = with_ring(timing());
            voice.start(100).unwrap();
            accept(&mut client);
            for frame in expected(100) {
                confirm(&voice);
                assert_eq!(audio(&client.expect(AUDIO)), Some(frame));
            }
            confirm(&voice);
            assert_eq!(client.expect(AUDIO), [0x10, 1]);
            thread::sleep(Duration::from_millis(600));
            wait_phase(&voice, "awaiting the end");
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            assert!(!voice.status().notice && voice.status().ready);
        }

        #[test]
        fn a_lost_ring_ends_the_listening_for_good() {
            let long = Timing {
                signal: Duration::from_secs(5),
                fresh: Duration::from_secs(5),
                ..timing()
            };
            let (voice, _, mut client) = with_ring(long);
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            confirm(&voice);
            for _ in 0..5 {
                client.expect(AUDIO);
            }
            voice.set_ring(false);
            let sent = voice.status().sent;
            assert!(voice.lock().source.is_none());
            while client.receive().unwrap().0 != RUN_REQUEST {}
            voice.set_ring(true);
            confirm(&voice);
            event(&mut client, EVENT_TTS_START);
            expect_silence(&mut client);
            let status = voice.status();
            assert_eq!((status.sent, status.notice), (sent, true));
            event(&mut client, EVENT_RUN_END);
            assert_eq!(client.expect(RESPONSE_FINISHED), []);
            wait_phase(&voice, "idle");
            assert!(voice.status().notice);
            voice.start(1).unwrap();
            assert!(!voice.status().notice);
        }

        #[test]
        fn a_lost_ring_leaves_the_answer_but_mute_does_not() {
            let (voice, _, mut client) = with_ring(timing());
            voice.start(1).unwrap();
            accept(&mut client);
            confirm(&voice);
            client.expect(AUDIO);
            assert_eq!(client.expect(AUDIO), [0x10, 1]);
            wait_phase(&voice, "awaiting the end");
            voice.set_ring(false);
            expect_silence(&mut client);
            assert_eq!(voice.status().phase, "awaiting the end");
            assert!(!voice.status().wake() && !voice.status().notice);
            voice.set_mute(Mute::Unknown);
            assert_eq!(client.expect(RUN_REQUEST), []);
            assert!(voice.status().notice);
        }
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

            fn send_first(&mut self, _: u32, _: &[u8]) -> io::Result<()> {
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
}
