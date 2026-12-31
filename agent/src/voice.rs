use crate::proto::{Fields, FrameError, Message, Value};
use crate::timers::{self, Dismissal, Timers};
#[cfg(feature = "announce")]
use crate::{
    http_source::MAX_URL_BYTES,
    output::Order,
    speech::{End, Speaker, Ticket},
};
#[cfg(feature = "announce-https")]
use crate::{session_time::Clock, way::Chooser};
#[path = "voice/follow_up.rs"]
mod follow_up;
#[cfg(feature = "announce")]
#[path = "voice/stream.rs"]
mod stream;

#[cfg(feature = "announce")]
use follow_up::EVENT_INTENT_END;
use follow_up::{EVENT_STT_VAD_START, FollowUp};
#[cfg(feature = "announce")]
use std::sync::atomic::AtomicBool;
use std::{
    fmt,
    io::{self, BufRead, ErrorKind, Read, Write},
    mem,
    ops::{Deref, DerefMut},
    os::unix::net::UnixStream,
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant},
};
#[cfg(feature = "announce")]
use stream::{EVENT_STREAM_END, EVENT_STREAM_START, FEATURE_SPEAKER};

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
pub const SET_CONFIGURATION: u32 = 123;

const FEATURE_VOICE_ASSISTANT: u64 = 1;
const FEATURE_API_AUDIO: u64 = 4;
#[cfg(feature = "announce")]
const FEATURE_ANNOUNCE: u64 = 16;
#[cfg(feature = "announce")]
const FEATURE_START_CONVERSATION: u64 = 32;
const FEATURE_WAKE_WORD_AUDIO: u64 = 128;
const FEATURES: u64 = FEATURE_VOICE_ASSISTANT | FEATURE_API_AUDIO;

const SUBSCRIBE_API_AUDIO: u64 = 1 | 4;
const SUBSCRIBE_WAKE_WORD_AUDIO: u64 = 8;
const REQUEST_USE_VAD: u64 = 1;

const EVENT_ERROR: u64 = 0;
const EVENT_RUN_START: u64 = 1;
const EVENT_RUN_END: u64 = 2;
const EVENT_STT_START: u64 = 3;
const EVENT_STT_END: u64 = 4;
const EVENT_INTENT_START: u64 = 5;
const EVENT_TTS_START: u64 = 7;
const EVENT_TTS_END: u64 = 8;
const EVENT_WAKE_WORD_END: u64 = 10;
const EVENT_STT_VAD_END: u64 = 12;
const EVENT_WAKE_WORD_REJECTED: u64 = 13;
const EVENT_INTENT_PROGRESS: u64 = 100;

const DUPLICATE_WAKE: &[u8] = b"duplicate_wake_up_detected";

pub const SAMPLE_RATE: usize = 16_000;
pub const FRAME_SAMPLES: usize = 512;
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 2;
pub const SEND_BUFFER: i32 = 16 * 1024;
pub const MAX_FRAMES: u32 = 937;
const DEFAULT_FRAMES: u32 = 94;
const MAX_LINE: u64 = 64;
const CLOSE_MARGIN: Duration = Duration::from_millis(250);

pub const COMMANDS: &str = "start [FRAMES], stop, mute on|off|unknown, status, timers, dismiss";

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

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn discard(&mut self);

    fn queued(&self) -> u32 {
        0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeWord {
    pub id: &'static str,
    pub phrase: &'static str,
    pub history: usize,
    pub light: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeAudio {
    pub bytes: u32,
    pub probability: u8,
    pub cutoff: u8,
}

pub struct Opening {
    pub source: Box<dyn AudioSource>,
    pub audio: WakeAudio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attention {
    pub epoch: u64,
    pub audio: bool,
    pub paired: Option<u64>,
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

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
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

#[cfg(any(
    feature = "simulated-peripherals",
    feature = "simulated-voice-input",
    all(feature = "ul9-button", opendot_ul9)
))]
#[derive(Clone, Copy)]
pub(crate) struct ActionPress {
    epoch: u64,
    run: u32,
    pub(crate) idle: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Muted,
    MuteUnknown,
    NoClient,
    Reconnecting,
    Busy,
    Length,
    InputClosed,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    Signalling,
    Stopping,
    OutputFailed,
    #[cfg_attr(
        not(any(
            feature = "simulated-peripherals",
            feature = "simulated-voice-input",
            all(feature = "ul9-button", opendot_ul9)
        )),
        allow(dead_code)
    )]
    Dismissed,
    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    Outdated,
    Unsure,
    #[cfg_attr(
        not(any(
            feature = "simulated-peripherals",
            feature = "simulated-voice-input",
            all(feature = "ul9-button", opendot_ul9)
        )),
        allow(dead_code)
    )]
    EndedFollowUp,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Muted => f.write_str("muted"),
            Self::MuteUnknown => f.write_str("the mute state is unknown"),
            Self::NoClient => f.write_str("no Assist client is subscribed"),
            Self::Reconnecting => f.write_str("waiting for the previous pipeline"),
            Self::Busy => f.write_str("a run is active"),
            Self::Length => write!(f, "use 1-{MAX_FRAMES} frames"),
            Self::InputClosed => f.write_str("the input is not open"),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            Self::Signalling => f.write_str("the signalling is not verified"),
            Self::Stopping => f.write_str("the agent stops"),
            Self::OutputFailed => f.write_str("the output failed"),
            Self::Dismissed => f.write_str("it silenced the finished timer"),
            Self::Outdated => f.write_str("the conditions changed since it was heard"),
            Self::Unsure => f.write_str("it needs a second opinion and there is none"),
            Self::EndedFollowUp => f.write_str("it ended the follow-up"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    #[cfg_attr(not(feature = "announce"), allow(dead_code))]
    Quieting {
        deadline: Instant,
        frames: u32,
    },
    Starting {
        deadline: Instant,
    },
    Requested {
        deadline: Instant,
    },
    Streaming {
        started: Instant,
    },
    AwaitingEnd {
        deadline: Instant,
    },
    Aborting,
    Draining {
        deadline: Instant,
        heard: bool,
    },
    Retiring {
        deadline: Instant,
    },
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Quieting { .. } | Self::Starting { .. } => "starting",
            Self::Requested { .. } => "requested",
            Self::Streaming { .. } => "streaming",
            Self::AwaitingEnd { .. } => "awaiting the end",
            Self::Aborting => "aborting",
            Self::Draining { .. } | Self::Retiring { .. } => "draining",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub mute: Mute,
    #[cfg_attr(
        not(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        )),
        allow(dead_code)
    )]
    pub closings: u64,
    pub subscribed: bool,
    pub reconnecting: bool,
    pub phase: &'static str,
    #[cfg_attr(
        not(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        )),
        allow(dead_code)
    )]
    pub capture: Capture,
    pub run: u32,
    pub sent: u32,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub ready: bool,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub responding: bool,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub answering: bool,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub failures: u64,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub timer: Option<timers::Light>,
    #[cfg(feature = "simulated-peripherals")]
    pub output_healthy: bool,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(test, feature = "panel-ring", opendot_ul9)
    ))]
    pub notice: bool,
}

#[cfg(feature = "simulated-peripherals")]
impl Status {
    pub fn wake(&self) -> bool {
        self.mute == Mute::Off && self.ready && self.output_healthy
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
        )?;
        if self.reconnecting {
            f.write_str(", waiting for the previous pipeline")?;
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Timing {
    pub frame: Duration,
    pub response: Duration,
    pub end: Duration,
    pub retire: Duration,
    #[cfg(feature = "announce")]
    pub early: Duration,
    pub drain: Duration,
    pub lag: Duration,
    pub probe: Duration,
    pub answer: Duration,
    pub claim: Duration,
    pub silence: Duration,
    pub run: Duration,
    pub close: Duration,
    pub verdict: Duration,
    pub speech: Duration,
    pub unreported: Duration,
    pub hold: Duration,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub signal: Duration,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub fresh: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            frame: Duration::from_micros((FRAME_SAMPLES * 1_000_000 / SAMPLE_RATE) as u64),
            response: Duration::from_secs(10),
            end: Duration::from_secs(180),
            retire: Duration::from_secs(60),
            #[cfg(feature = "announce")]
            early: Duration::from_secs(300),
            drain: Duration::from_secs(2),
            lag: Duration::from_secs(1),
            probe: Duration::from_millis(500),
            answer: Duration::from_secs(1),
            claim: Duration::from_secs(10),
            silence: Duration::from_secs(90),
            run: Duration::from_secs(32),
            close: Duration::from_millis(2500),
            verdict: Duration::from_secs(4),
            speech: Duration::from_secs(8),
            unreported: Duration::from_secs(14),
            hold: Duration::from_millis(500),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            signal: Duration::from_millis(500),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            fresh: Duration::from_millis(250),
        }
    }
}

struct Client {
    id: u64,
    wake_audio: bool,
    #[cfg(feature = "announce")]
    streams: bool,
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
    before_stop: bool,
}

#[cfg(feature = "announce")]
struct Speech {
    id: u64,
    announcement: bool,
    early: bool,
    stopped: bool,
    limit: Option<Instant>,
    finished: Option<(String, Order)>,
    ticket: Arc<Ticket>,
}

#[cfg(any(
    feature = "simulated-peripherals",
    all(feature = "panel-ring", opendot_ul9)
))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    Fresh,
    Stale,
    Refused,
}

#[cfg(any(
    feature = "simulated-peripherals",
    all(feature = "panel-ring", opendot_ul9)
))]
struct Ring {
    ready: bool,
    since: Instant,
    checked: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tts {
    Waiting,
    Started,
    Ended,
}

#[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Demand {
    Ordinary,
    Supervised,
    Announced,
}

struct Inner {
    #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
    demand: Option<Demand>,
    #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
    attempt: Option<(u64, u32)>,
    #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
    normal_end: bool,
    #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
    delivered: bool,
    next_id: u64,
    epoch: u64,
    claims: u64,
    phrase: Option<&'static str>,
    mute: Mute,
    switch: Option<Mute>,
    closings: u64,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    ring: Option<Ring>,
    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    failures: u64,
    notice: bool,
    owner: Option<Client>,
    waiting: Option<Waiting>,
    phase: Phase,
    source: Option<Box<dyn AudioSource>>,
    capture: Capture,
    responding: bool,
    tts: Tts,
    #[cfg(feature = "announce")]
    speech: Option<Speech>,
    #[cfg(feature = "announce")]
    url: Option<Option<String>>,
    #[cfg(feature = "announce")]
    early: bool,
    #[cfg(feature = "announce")]
    replied: bool,
    #[cfg(feature = "announce")]
    stream: Option<stream::Stream>,
    #[cfg(feature = "announce")]
    discarded: u32,
    unanswered: bool,
    ended: bool,
    started: bool,
    losses: Vec<Lost>,
    probe: Option<Probe>,
    run: u32,
    sent: u32,
    wake_active: bool,
    audio: Option<WakeAudio>,
    lead: u32,
    verdict: Option<Instant>,
    accepted: bool,
    forget: Option<Forget>,
    remembered: Option<u64>,
    owed: Vec<Owed>,
    unreported: Vec<u64>,
    follow: FollowUp,
    held: Option<Instant>,
}

struct Lost {
    link: u64,
    until: Instant,
}

struct Owed {
    link: u64,
    started: bool,
    spoke: bool,
    until: Option<Instant>,
}

impl Inner {
    #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
    fn matches_attempt(&self) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|owner| self.attempt == Some((owner.id, self.run)))
    }
    fn mute(&self) -> Mute {
        self.switch
            .map_or(self.mute, |switch| self.mute.strictest(switch))
    }

    fn reconnecting(&self) -> bool {
        let owes = |owner: &Client| self.owed.iter().any(|owed| owed.link == owner.id);
        self.owner.as_ref().is_some_and(owes)
            || self.losses.iter().any(|lost| Instant::now() < lost.until)
    }

    fn gain(&mut self, client: Client, timing: &Timing) {
        let id = client.id;
        self.owner = Some(client);
        if let Some(owed) = self.owed.iter_mut().find(|owed| owed.link == id) {
            let wait = if owed.started {
                timing.retire
            } else {
                timing.drain
            };
            owed.until = Some(Instant::now() + wait);
        }
        self.report_cut();
    }

    fn report_cut(&mut self) {
        let Some(id) = self.owner.as_ref().map(|owner| owner.id) else {
            return;
        };
        if self.owed.iter().any(|owed| owed.link == id) {
            return;
        }
        if let Some(at) = self.unreported.iter().position(|&link| link == id) {
            self.unreported.swap_remove(at);
            self.responding = true;
        }
    }

    fn cut_answer(&mut self, id: u64) {
        if !self.unreported.contains(&id) {
            self.unreported.push(id);
        }
    }

    fn pay(&mut self, id: u64, kind: u64, timing: &Timing) -> bool {
        let Some(at) = self.owed.iter().position(|owed| owed.link == id) else {
            return false;
        };
        let owed = &mut self.owed[at];
        if kind == EVENT_RUN_START && !owed.started {
            owed.started = true;
            owed.until = owed.until.map(|_| Instant::now() + timing.retire);
        }
        if kind == EVENT_TTS_START && !mem::replace(&mut owed.spoke, true) {
            self.cut_answer(id);
        }
        if kind == EVENT_RUN_END {
            self.owed.swap_remove(at);
            self.losses.retain(|lost| lost.link != id);
            self.report_cut();
            eprintln!("voice: the pipeline from before the subscription ended");
        }
        true
    }

    fn lose(&mut self, link: u64, wait: Duration) {
        let now = Instant::now();
        self.losses
            .retain(|lost| lost.link != link && now < lost.until);
        self.losses.push(Lost {
            link,
            until: now + wait,
        });
        self.epoch += 1;
    }

    fn find(&mut self) -> bool {
        let now = Instant::now();
        self.losses.retain(|lost| now < lost.until);
        let first = (0..self.losses.len()).min_by_key(|&at| self.losses[at].until);
        first.map(|at| self.losses.remove(at)).is_some()
    }

    fn owned_by(&self, id: u64) -> bool {
        self.owner.as_ref().is_some_and(|owner| owner.id == id)
    }

    fn settle(&mut self, phase: Phase, why: &str) {
        #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
        {
            self.demand = None;
        }
        self.source = None;
        self.capture = Capture::Waiting;
        self.verdict = None;
        self.follow.listening = None;
        self.phase = phase;
        #[cfg(feature = "announce")]
        if !matches!(phase, Phase::AwaitingEnd { .. }) {
            self.url = None;
        }
        eprintln!(
            "voice: run {} {}, {why}, {} frames sent",
            self.run,
            phase.name(),
            self.sent
        );
    }

    fn cancel(&mut self, why: &str) -> bool {
        self.disarm(why);
        #[cfg(feature = "announce")]
        if self.stream.as_ref().is_some_and(|stream| !stream.playing()) {
            self.drop_stream();
        }
        let phase = match self.phase {
            Phase::Idle | Phase::Aborting | Phase::Draining { .. } | Phase::Retiring { .. } => {
                return false;
            }
            Phase::Quieting { .. } | Phase::Starting { .. } => Phase::Idle,
            _ => Phase::Aborting,
        };
        self.settle(phase, why);
        self.leave_notice();
        true
    }

    fn abort(&mut self, why: &str) {
        if self.cancel(why) {
            self.failed();
        }
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn failed(&mut self) {
        self.failures += 1;
    }

    #[cfg(not(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    )))]
    fn failed(&mut self) {}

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
                #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
                if let Some(mode) = self.demand {
                    if mode != Demand::Ordinary || !matches!(self.phase, Phase::Streaming { .. }) {
                        return;
                    }
                    self.demand = Some(Demand::Announced);
                }
                eprintln!("voice: run {} ready to speak", self.run);
            }
        }
    }

    #[cfg(not(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    )))]
    fn ring_ready(&self) -> bool {
        true
    }

    #[cfg(not(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    )))]
    fn has_ring(&self) -> bool {
        false
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn has_ring(&self) -> bool {
        self.ring.is_some()
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn ring_ready(&self) -> bool {
        self.ring.as_ref().is_none_or(|ring| ring.ready)
    }

    #[cfg(not(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    )))]
    fn unlit(&self) -> bool {
        false
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn unlit(&self) -> bool {
        self.ring
            .as_ref()
            .is_some_and(|ring| ring.checked.is_none())
    }

    fn reserved(&self) -> bool {
        matches!(
            self.phase,
            Phase::Quieting { .. }
                | Phase::Starting { .. }
                | Phase::Requested { .. }
                | Phase::Streaming { .. }
        )
    }

    fn enter(&mut self, phrase: Option<&'static str>) {
        self.run = self.run.wrapping_add(1);
        self.epoch += 1;
        self.follow.entered();
        self.phrase = phrase;
        self.sent = 0;
        self.notice = false;
        self.audio = None;
        self.lead = 0;
        self.verdict = None;
        self.accepted = false;
        #[cfg(feature = "announce")]
        {
            self.url = None;
            self.early = false;
            self.replied = false;
            self.drop_stream();
        }
    }

    fn holds_wake_audio(&self) -> bool {
        self.audio.as_ref().is_some_and(|audio| match self.phase {
            Phase::Starting { .. } | Phase::Requested { .. } => true,
            Phase::Streaming { .. } => {
                u64::from(self.sent) * (FRAME_BYTES as u64) < u64::from(audio.bytes)
            }
            _ => false,
        })
    }

    fn cut_wake_audio(&mut self, why: &str) {
        if self.holds_wake_audio() {
            self.cancel(why);
        }
    }

    fn ask_wake_audio(&mut self, id: u64, wanted: bool) {
        if let Some(waiting) = self.waiting.as_mut().filter(|w| w.client.id == id) {
            waiting.client.wake_audio = wanted;
        }
        let Some(owner) = self.owner.as_mut().filter(|owner| owner.id == id) else {
            return;
        };
        if owner.wake_audio == wanted {
            return;
        }
        owner.wake_audio = wanted;
        self.epoch += 1;
        if !wanted {
            self.cut_wake_audio("the client no longer asks for the wake word");
        }
    }

    fn listens(&self) -> bool {
        self.mute() == Mute::Off
            && self.ring_ready()
            && self.owner.is_some()
            && self.waiting.is_none()
            && self.wake_active
            && self.phase == Phase::Idle
            && !self.responding
            && !self.reconnecting()
            && self.held.is_none()
    }

    fn forget_revoked(&mut self) {
        if self
            .remembered
            .is_some_and(|epoch| epoch != self.epoch || !self.listens())
        {
            self.remembered = None;
            if let Some(forget) = &self.forget {
                forget();
            }
        }
    }

    fn expire(&mut self, now: Instant) {
        if matches!(self.phase, Phase::Streaming { .. })
            && self.verdict.is_some_and(|until| now >= until)
        {
            self.abort("no verdict on the wake word");
        }
    }

    fn keep_pace(&mut self, now: Instant, verdict: Duration) {
        if self.audio.is_some() {
            self.lead = self.source.as_ref().map_or(0, |source| source.queued());
            self.verdict = (!self.accepted).then(|| now + verdict);
        }
    }

    fn close(&mut self) {
        self.waiting = None;
        self.refuse_follow_up("the agent stops");
        if self.reserved() {
            self.cancel("the agent stops");
        }
    }

    fn drop_run(&mut self, why: &str) {
        let ending = matches!(
            self.phase,
            Phase::Aborting | Phase::Draining { .. } | Phase::Retiring { .. }
        );
        if self.phase != Phase::Idle {
            self.settle(Phase::Idle, why);
            if !ending {
                self.leave_notice();
            }
        }
    }

    fn leave_notice(&mut self) {
        if self.sent > 0 {
            self.notice = true;
            eprintln!(
                "voice: run {} cancelled, Home Assistant may have acted on part of the request; check the result",
                self.run
            );
        }
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn capturing(&self) -> bool {
        matches!(
            self.phase,
            Phase::Starting { .. } | Phase::Requested { .. } | Phase::Streaming { .. }
        )
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn set_ring(&mut self, ready: bool) {
        let ring = self.ring.get_or_insert_with(|| Ring {
            ready,
            since: Instant::now(),
            checked: None,
        });
        ring.ready = ready;
        if ready {
            self.epoch += 1;
        } else {
            self.lose_ring("the signalling failed");
        }
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn lose_ring(&mut self, why: &str) {
        self.refuse_follow_up("the ring is lost");
        if let Some(ring) = &mut self.ring {
            ring.ready = false;
        }
        self.epoch += 1;
        if self.reserved() {
            self.abort(why);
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
    fn follow_answer(&mut self, now: Instant, rest: Duration) {
        if !matches!(self.phase, Phase::AwaitingEnd { .. }) {
            return;
        }
        let Some(speech) = &mut self.speech else {
            return;
        };
        let limit = speech.limit.filter(|_| speech.early);
        let (Some(limit), Some(end)) = (limit, speech.ticket.end()) else {
            return;
        };
        speech.limit = None;
        if end == End::Broken {
            self.abort("the answer broke off");
        } else {
            self.phase = Phase::AwaitingEnd {
                deadline: limit.min(now + rest),
            };
        }
    }

    #[cfg(feature = "announce")]
    fn has_pending_early_answer(&self) -> bool {
        matches!(self.phase, Phase::AwaitingEnd { .. })
            && self.speech.as_ref().is_some_and(|speech| {
                speech.early
                    && !speech.stopped
                    && matches!(speech.ticket.end(), None | Some(End::Unheard))
            })
    }

    #[cfg(not(feature = "announce"))]
    fn has_pending_early_answer(&self) -> bool {
        false
    }

    #[cfg(all(
        feature = "announce",
        any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        )
    ))]
    fn answering(&self) -> Option<bool> {
        let speech = self.speech.as_ref().filter(|speech| speech.early)?;
        if !matches!(self.phase, Phase::AwaitingEnd { .. }) {
            return None;
        }
        match speech.ticket.end() {
            None => Some(true),
            Some(End::Unheard) => None,
            Some(End::Played | End::Broken) => Some(false),
        }
    }

    #[cfg(all(
        not(feature = "announce"),
        any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        )
    ))]
    fn answering(&self) -> Option<bool> {
        None
    }

    #[cfg(feature = "announce")]
    fn spoke(&self) -> bool {
        self.tts != Tts::Waiting || self.replied
    }

    #[cfg(not(feature = "announce"))]
    fn spoke(&self) -> bool {
        self.tts != Tts::Waiting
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
            Phase::Idle | Phase::Quieting { .. } | Phase::Starting { .. } => true,
            Phase::Draining { .. } | Phase::Retiring { .. } => self.announcing(),
            _ => false,
        };
        self.played()
            .filter(|_| self.responding && settled && self.held.is_none())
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
    pub fn until(deadline: Instant) -> Self {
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

type Observer = Box<dyn Fn(bool) + Send + Sync>;

type Forget = Box<dyn Fn() + Send>;

type Seen = (Mute, u64, &'static str, Capture, bool);

struct Word {
    phrase: &'static str,
    epoch: u64,
    paired: Option<u64>,
}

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
            inner.notice,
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
        self.inner.forget_revoked();
        if let Some(observer) = self.observer
            && Self::seen(&self.inner) != self.before
        {
            observer(self.inner.notice);
        }
    }
}

#[derive(Default)]
struct Released {
    unanswered: bool,
    open: bool,
}

pub struct Voice {
    timing: Timing,
    make_source: MakeSource,
    inner: Mutex<Inner>,
    observer: OnceLock<Observer>,
    #[cfg(feature = "announce")]
    speaker: OnceLock<Arc<dyn Speaker>>,
    #[cfg(feature = "announce")]
    streams: AtomicBool,
    #[cfg(feature = "announce-https")]
    chooser: OnceLock<Arc<Chooser>>,
    timers: OnceLock<Arc<Timers>>,
    wake_word: OnceLock<WakeWord>,
    closing: OnceLock<Instant>,
    released: Condvar,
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
                #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
                demand: None,
                #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
                attempt: None,
                #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
                normal_end: false,
                #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
                delivered: false,
                next_id: 0,
                epoch: 0,
                claims: 0,
                phrase: None,
                mute: Mute::Unknown,
                switch: None,
                closings: 0,
                #[cfg(any(
                    feature = "simulated-peripherals",
                    all(feature = "panel-ring", opendot_ul9)
                ))]
                ring: None,
                #[cfg(any(
                    feature = "simulated-peripherals",
                    all(feature = "panel-ring", opendot_ul9)
                ))]
                failures: 0,
                notice: false,
                owner: None,
                waiting: None,
                phase: Phase::Idle,
                source: None,
                capture: Capture::Waiting,
                responding: false,
                tts: Tts::Waiting,
                #[cfg(feature = "announce")]
                speech: None,
                #[cfg(feature = "announce")]
                url: None,
                #[cfg(feature = "announce")]
                early: false,
                #[cfg(feature = "announce")]
                replied: false,
                #[cfg(feature = "announce")]
                stream: None,
                #[cfg(feature = "announce")]
                discarded: 0,
                unanswered: false,
                ended: false,
                started: false,
                losses: Vec::new(),
                probe: None,
                run: 0,
                sent: 0,
                wake_active: true,
                audio: None,
                lead: 0,
                verdict: None,
                accepted: false,
                forget: None,
                remembered: None,
                owed: Vec::new(),
                unreported: Vec::new(),
                follow: FollowUp::default(),
                held: None,
            }),
            observer: OnceLock::new(),
            #[cfg(feature = "announce")]
            speaker: OnceLock::new(),
            #[cfg(feature = "announce")]
            streams: AtomicBool::new(false),
            #[cfg(feature = "announce-https")]
            chooser: OnceLock::new(),
            timers: OnceLock::new(),
            wake_word: OnceLock::new(),
            closing: OnceLock::new(),
            released: Condvar::new(),
        }
    }

    #[cfg(feature = "announce")]
    pub fn set_speaker(&self, speaker: Arc<dyn Speaker>) -> bool {
        self.speaker.set(speaker).is_ok()
    }

    #[cfg(feature = "announce-https")]
    pub fn set_chooser(&self, chooser: Arc<Chooser>) -> bool {
        self.chooser.set(chooser).is_ok()
    }

    #[cfg(feature = "announce-https")]
    pub fn chooser(&self) -> Option<&Arc<Chooser>> {
        self.chooser.get()
    }

    #[cfg(feature = "announce-https")]
    pub fn settled(&self, id: u64) -> bool {
        let rings = |timers: &Arc<Timers>| {
            matches!(timers.light(Instant::now()), timers::Light::Ringing(_))
        };
        if self.timers.get().is_some_and(rings) {
            return false;
        }
        let inner = self.lock();
        self.closing().is_none()
            && inner.owned_by(id)
            && !inner.reconnecting()
            && inner.waiting.is_none()
            && inner.held.is_none()
            && matches!(inner.phase, Phase::Idle)
            && !inner.unanswered
            && !inner.responding
            && inner.speech.is_none()
            && inner.follow.armed.is_none()
            && inner.follow.listening.is_none()
            && !self.playing()
            && self.quiet()
    }

    #[cfg(feature = "announce-https")]
    pub fn owns(&self, id: u64) -> bool {
        self.lock().owned_by(id)
    }

    #[cfg(feature = "announce-https")]
    pub fn hint(&self, id: u64, url: &str, clock: Option<&Arc<Clock>>) {
        if let Some(chooser) = self.chooser.get().filter(|_| self.owns(id)) {
            if let Some(clock) = clock {
                chooser.attend(clock);
            }
            chooser.hint(url);
        }
    }

    #[cfg(feature = "announce-https")]
    fn learn(&self, id: u64, payload: &[u8]) -> io::Result<()> {
        let Some(chooser) = self.chooser.get().filter(|_| self.owns(id)) else {
            return Ok(());
        };
        if let Some(url) = answer_url(payload)? {
            chooser.learn(url);
        }
        Ok(())
    }

    pub fn set_timers(&self, timers: Arc<Timers>) -> bool {
        let inner = self.lock();
        let open = inner.mute() == Mute::Off;
        let set = self.timers.set(Arc::clone(&timers)).is_ok();
        if set {
            timers.gate(open);
        }
        set
    }

    #[cfg_attr(
        not(any(
            test,
            feature = "simulated-voice-input",
            all(feature = "satellite", opendot_ul9)
        )),
        allow(dead_code)
    )]
    pub fn offer_wake_word(&self, wake_word: WakeWord) -> bool {
        self.wake_word.set(wake_word).is_ok()
    }

    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    pub fn wake_history(&self) -> usize {
        self.wake_word.get().map_or(0, |word| word.history)
    }

    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    pub fn on_forget(&self, forget: impl Fn() + Send + 'static) {
        self.lock().forget = Some(Box::new(forget));
    }

    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    pub fn retain<T>(&self, epoch: u64, keep: impl FnOnce() -> T) -> Option<T> {
        let mut inner = self.lock();
        if self.listening_epoch(&inner) != epoch
            || !inner.listens()
            || !self.sends_wake_audio(&inner)
        {
            return None;
        }
        inner.remembered = Some(inner.epoch);
        Some(keep())
    }

    fn configuration(&self) -> Vec<u8> {
        let Some(word) = self.wake_word.get() else {
            return Vec::new();
        };
        let available = Message::default()
            .string(1, word.id)
            .string(2, word.phrase)
            .string(3, "en");
        let mut response = Message::default().bytes(1, &available.into_bytes());
        if self.lock().wake_active {
            response = response.string(2, word.id);
        }
        response.uint(3, 1).into_bytes()
    }

    fn configure(&self, id: u64, payload: &[u8]) -> io::Result<()> {
        let Some(word) = self.wake_word.get() else {
            return Ok(());
        };
        let mut asked = Vec::new();
        for field in Fields::new(payload) {
            if let (1, value) = field.map_err(malformed)? {
                let Value::Bytes(name) = value else {
                    return Err(malformed(FrameError::WireType));
                };
                asked.push(name);
            }
        }
        let mut inner = self.lock();
        let waits = inner.waiting.as_ref().is_some_and(|w| w.client.id == id);
        if !inner.owned_by(id) && !waits {
            eprintln!("voice: wake word choice ignored, the client is not subscribed");
            return Ok(());
        }
        let active = asked.contains(&word.id.as_bytes());
        if active != inner.wake_active {
            inner.wake_active = active;
            inner.epoch += 1;
            let state = if active { "on" } else { "off" };
            eprintln!("voice: wake word {:?} {state}", word.id);
            if !active {
                inner.cut_wake_audio("the wake word was switched off");
                inner.wake();
            }
        }
        Ok(())
    }

    pub fn occupied(&self) -> bool {
        let inner = self.lock();
        inner.phase != Phase::Idle || inner.responding
    }

    fn calm(&self) -> Option<u64> {
        self.timers.get().map_or(Some(0), |timers| timers.calm())
    }

    fn dismiss(&self, by: Dismissal) -> bool {
        self.timers.get().is_some_and(|timers| timers.dismiss(by))
    }

    fn timer(&self, id: u64, payload: &[u8]) -> io::Result<()> {
        let Some(timers) = self.timers.get() else {
            return Ok(());
        };
        let event = timers::decode(payload).map_err(malformed)?;
        let inner = self.lock();
        let waits = inner.waiting.as_ref().is_some_and(|w| w.client.id == id);
        let known = inner.owned_by(id) || waits;
        drop(inner);
        match event {
            _ if !known => eprintln!("timers: ignored, the client is not subscribed"),
            Ok(event) => timers.receive(event),
            Err(reason) => eprintln!("timers: refused, {reason}"),
        }
        Ok(())
    }

    #[cfg(feature = "announce")]
    fn takes_answer(&self, inner: &Inner, id: u64) -> bool {
        inner.owned_by(id)
            && matches!(inner.phase, Phase::AwaitingEnd { .. })
            && !inner.unanswered
            && self.closing().is_none()
    }

    #[cfg(feature = "announce")]
    fn answer(&self, id: u64, payload: &[u8], order: Order) -> io::Result<()> {
        let mut inner = self.lock();
        inner.follow_answer(Instant::now(), self.timing.end);
        if !self.takes_answer(&inner, id) {
            if inner.owned_by(id) {
                inner.drop_stream();
            }
            return Ok(());
        }
        if inner.owner.as_ref().is_some_and(|owner| owner.streams) {
            return self.answer_stream(&mut inner, payload, order);
        }
        let url = answer_url(payload)?;
        if let Some(speech) = inner.speech.as_mut().filter(|speech| speech.early) {
            speech.finished = url.map(|url| (url.to_owned(), order));
            self.retry_answer(&mut inner);
            return Ok(());
        }
        let Some(url) = url else {
            eprintln!("voice: the answer has no audio");
            return Ok(());
        };
        self.say_answer(&mut inner, url, None, order);
        Ok(())
    }

    #[cfg(feature = "announce")]
    fn retry_answer(&self, inner: &mut Inner) {
        let Some(speech) = &mut inner.speech else {
            return;
        };
        let Some(end) = speech.ticket.end() else {
            return;
        };
        let wanted = end == End::Unheard
            && !speech.stopped
            && matches!(inner.phase, Phase::AwaitingEnd { .. } | Phase::Idle)
            && self.closing().is_none();
        if let Some((url, order)) = speech.finished.take().filter(|_| wanted) {
            self.say_answer(inner, &url, None, order);
        }
    }

    #[cfg(feature = "announce")]
    fn limit_answer(&self, inner: &mut Inner, now: Instant) -> Wait {
        let Some(speech) = &mut inner.speech else {
            return Wait::default();
        };
        match speech.limit {
            Some(limit) if now < limit => Wait::until(limit),
            Some(_) => {
                speech.limit = None;
                eprintln!("voice: run {} answer is too long", inner.run);
                self.hush(inner);
                Wait::default()
            }
            None => Wait::default(),
        }
    }

    #[cfg(not(feature = "announce"))]
    fn limit_answer(&self, _: &mut Inner, _: Instant) -> Wait {
        Wait::default()
    }

    #[cfg(feature = "announce")]
    fn answer_early(&self, id: u64, order: Order) {
        let mut inner = self.lock();
        let started = inner.early || inner.speech.is_some() || inner.tts == Tts::Ended;
        if !self.takes_answer(&inner, id) || started || self.speaker.get().is_none() {
            return;
        }
        inner.early = true;
        let Some(url) = inner.url.take().flatten() else {
            eprintln!(
                "voice: run {} has no address for an early answer, waiting for its end",
                inner.run
            );
            return;
        };
        let limit = Instant::now() + self.timing.early;
        self.say_answer(&mut inner, &url, Some(limit), order);
    }

    #[cfg(feature = "announce")]
    fn say_answer(&self, inner: &mut Inner, url: &str, limit: Option<Instant>, order: Order) {
        let (Some(speaker), Some(owner)) = (self.speaker.get(), &inner.owner) else {
            return;
        };
        let early = limit.is_some();
        let ticket = Ticket::new(Arc::clone(&owner.waker));
        match speaker.answer(url, early, order, ticket.completion()) {
            Ok(id) => {
                inner.responding = true;
                inner.replied = true;
                inner.speech = Some(Speech {
                    id,
                    announcement: false,
                    early,
                    stopped: false,
                    limit,
                    finished: None,
                    ticket,
                });
                if let Some(deadline) = limit {
                    inner.phase = Phase::AwaitingEnd { deadline };
                }
                let how = if early { " early" } else { "" };
                eprintln!("voice: run {} answer playing{how}", inner.run);
            }
            Err(reason) => eprintln!("voice: the answer is not played, {reason}"),
        }
    }

    #[cfg(feature = "announce")]
    fn keep_url(&self, id: u64, payload: &[u8]) -> io::Result<()> {
        let url = answer_url(payload)?.filter(|url| url.len() <= MAX_URL_BYTES);
        let mut inner = self.lock();
        if inner.owned_by(id) && inner.url.is_none() {
            inner.url = Some(url.map(str::to_owned));
        }
        Ok(())
    }

    #[cfg(feature = "announce")]
    fn announce(&self, id: u64, payload: &[u8], order: Order) -> io::Result<Reply> {
        let (urls, conversation) = announcement(payload)?;
        #[cfg(feature = "announce-https")]
        for url in &urls {
            self.hint(id, url, order.clock.as_ref());
        }
        let Some(speaker) = self.speaker.get() else {
            return Ok(None);
        };
        let mut inner = self.lock();
        let owner = inner.owner.as_ref().filter(|owner| owner.id == id);
        let Some(owner) = owner.filter(|_| inner.held.is_none()) else {
            return Ok(Some((RESPONSE_FINISHED, Vec::new())));
        };
        let ticket = Ticket::new(Arc::clone(&owner.waker));
        let done = ticket.completion();
        inner.epoch += 1;
        self.cut(&mut inner, "an announcement came");
        inner.unreported.retain(|&link| link != id);
        let mut follows = conversation && self.offers_follow_up(&inner);
        let spoken = if self.closing().is_some() {
            Err("the agent stops".into())
        } else if conversation && !follows {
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
                self.hush(&mut inner);
                follows = false;
                0
            }
        };
        inner.drop_stream();
        inner.responding = true;
        inner.speech = Some(Speech {
            id,
            announcement: true,
            early: false,
            stopped: false,
            limit: None,
            finished: None,
            ticket,
        });
        if follows {
            inner.arm_after_announcement();
        }
        Ok(None)
    }

    #[cfg(feature = "announce")]
    fn hush(&self, inner: &mut Inner) {
        if let (Some(speaker), Some(speech)) = (self.speaker.get(), &mut inner.speech) {
            speech.finished = None;
            speaker.hush(speech.id);
        }
        inner.drop_stream();
    }

    #[cfg(feature = "announce")]
    fn playing(&self) -> bool {
        self.speaker.get().is_some_and(|speaker| speaker.playing())
    }

    #[cfg(not(feature = "announce"))]
    fn playing(&self) -> bool {
        false
    }

    #[cfg(feature = "announce")]
    fn generation(&self) -> u64 {
        self.speaker.get().map_or(0, |speaker| speaker.generation())
    }

    #[cfg(not(feature = "announce"))]
    fn generation(&self) -> u64 {
        0
    }

    #[cfg(feature = "announce")]
    fn quiet(&self) -> bool {
        self.speaker.get().is_none_or(|speaker| speaker.quiet())
    }

    #[cfg(not(feature = "announce"))]
    fn quiet(&self) -> bool {
        true
    }

    #[cfg(feature = "announce")]
    fn healthy(&self) -> bool {
        self.speaker.get().is_none_or(|speaker| speaker.healthy())
    }

    #[cfg(not(feature = "announce"))]
    fn healthy(&self) -> bool {
        true
    }

    #[cfg(feature = "announce")]
    pub fn input_open(&self) -> bool {
        self.lock().reserved()
    }

    #[cfg(feature = "announce")]
    pub fn engaged(&self) -> bool {
        let rings = |timers: &Arc<Timers>| {
            matches!(timers.light(Instant::now()), timers::Light::Ringing(_))
        };
        if self.timers.get().is_some_and(rings) {
            return true;
        }
        let inner = self.lock();
        inner.phase != Phase::Idle || inner.responding || inner.speech.is_some()
    }

    fn guard(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn features(&self) -> u64 {
        let mut features = FEATURES;
        #[cfg(feature = "announce")]
        if self.speaker.get().is_some() {
            features |= FEATURE_ANNOUNCE;
        }
        #[cfg(feature = "announce")]
        if self.offers_follow_up(&self.guard()) {
            features |= FEATURE_START_CONVERSATION;
        }
        if self.timers.get().is_some() {
            features |= timers::FEATURE;
        }
        if self.wake_word.get().is_some() {
            features |= FEATURE_WAKE_WORD_AUDIO;
        }
        features
    }

    fn lock(&self) -> Locked<'_> {
        let inner = self.guard();
        Locked {
            before: Locked::seen(&inner),
            inner,
            observer: self.observer.get(),
        }
    }

    pub fn observe(&self, observer: impl Fn(bool) + Send + Sync + 'static) -> bool {
        self.observer.set(Box::new(observer)).is_ok()
    }

    pub fn close(&self) {
        self.closing
            .get_or_init(|| Instant::now() + self.timing.close);
        let mut inner = self.lock();
        inner.epoch += 1;
        inner.close();
        #[cfg(feature = "announce")]
        self.hush(&mut inner);
        inner.wake();
    }

    pub fn closing(&self) -> Option<Instant> {
        self.closing.get().copied()
    }

    pub fn wait_closed(&self) -> bool {
        let Some(deadline) = self.closing() else {
            return false;
        };
        let limit = (deadline + CLOSE_MARGIN).saturating_duration_since(Instant::now());
        let (inner, _) = self
            .released
            .wait_timeout_while(self.guard(), limit, |inner| inner.owner.is_some())
            .unwrap_or_else(PoisonError::into_inner);
        inner.owner.is_none()
    }

    pub fn is_done(&self, id: u64) -> bool {
        let inner = self.lock();
        !inner.owned_by(id)
            || (matches!(inner.phase, Phase::Idle | Phase::Retiring { .. }) && !inner.responding)
    }

    pub fn leave(&self, id: u64, held: bool, unacknowledged: bool) {
        let inner = self.lock();
        if self.closing().is_none() || !inner.owned_by(id) {
            return;
        }
        let verdict = match inner.phase {
            Phase::Idle | Phase::Quieting { .. } | Phase::Starting { .. } => return,
            Phase::AwaitingEnd { .. } => "is complete and stays with the client, its end is open",
            Phase::Requested { .. } | Phase::Streaming { .. } | Phase::Aborting => {
                "is cut, the stop could not be sent"
            }
            Phase::Draining { .. } | Phase::Retiring { .. } if held => {
                "is cut, the stop could not be sent"
            }
            Phase::Retiring { .. } => "is cut, the client took the stop, its end is open",
            Phase::Draining { heard: true, .. } if !inner.unanswered => {
                "is cut, the client took the stop, its end is open"
            }
            Phase::Draining { .. } if unacknowledged => {
                "is cut, the stop was sent and not acknowledged"
            }
            Phase::Draining { .. } => "is cut, the stop reached the client's host, no answer",
        };
        eprintln!("voice: run {} {verdict}", inner.run);
    }

    pub fn status(&self) -> Status {
        let inner = self.lock();
        Status {
            mute: inner.mute(),
            closings: inner.closings,
            subscribed: inner.owner.is_some(),
            reconnecting: inner.reconnecting(),
            phase: inner.phase.name(),
            capture: inner.capture,
            run: inner.run,
            sent: inner.sent,
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            ready: inner.ring_ready(),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            responding: inner.responding && inner.answering() != Some(false),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            answering: inner.answering().is_some(),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            failures: inner.failures,
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            timer: self.timers.get().map(|timers| timers.light(Instant::now())),
            #[cfg(feature = "simulated-peripherals")]
            output_healthy: self.healthy(),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(test, feature = "panel-ring", opendot_ul9)
            ))]
            notice: inner.notice,
        }
    }

    pub fn start(&self, frames: u32) -> Result<(), Refused> {
        self.begin(&mut self.lock(), frames, None, || None)
    }

    #[cfg(test)]
    pub fn listening(&self) -> Option<u64> {
        self.attention().map(|attention| attention.epoch)
    }

    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    pub fn attention(&self) -> Option<Attention> {
        let inner = self.lock();
        let epoch = self.listening_epoch(&inner);
        let ready = inner.listens()
            && self.closing().is_none()
            && !self.playing()
            && self.quiet()
            && self.healthy();
        let audio = ready && self.sends_wake_audio(&inner);
        ready.then(|| Attention {
            epoch,
            audio,
            paired: self.calm().filter(|_| audio),
        })
    }

    fn listening_epoch(&self, inner: &Inner) -> u64 {
        let claimed = inner.epoch.wrapping_add(inner.claims);
        claimed.wrapping_add(self.generation())
    }

    fn sends_wake_audio(&self, inner: &Inner) -> bool {
        let shown = |word: &WakeWord| !word.light || inner.has_ring();
        self.wake_word.get().is_some_and(shown)
            && inner.owner.as_ref().is_some_and(|owner| owner.wake_audio)
    }

    #[cfg(test)]
    pub fn wake(&self, epoch: u64, phrase: &'static str) -> Result<(), Refused> {
        self.wake_with(epoch, phrase, None, || None)
    }

    #[cfg_attr(not(feature = "simulated-voice-input"), allow(dead_code))]
    pub fn wake_with(
        &self,
        epoch: u64,
        phrase: &'static str,
        paired: Option<u64>,
        open: impl FnOnce() -> Option<Opening>,
    ) -> Result<(), Refused> {
        let mut inner = self.lock();
        if inner.waiting.is_some()
            || inner.responding
            || self.playing()
            || !self.quiet()
            || !self.healthy()
            || self.listening_epoch(&inner) != epoch
        {
            return Err(Refused::Outdated);
        }
        if paired.is_none() && self.dismiss(Dismissal::WakeWord) {
            return Err(Refused::Dismissed);
        }
        let wanted = self.sends_wake_audio(&inner) && (paired.is_none() || self.calm() == paired);
        let word = Word {
            phrase,
            epoch,
            paired,
        };
        self.begin(&mut inner, MAX_FRAMES, Some(word), || {
            wanted.then(open).flatten()
        })
    }

    fn admit(&self, inner: &Inner, frames: u32) -> Result<(), Refused> {
        if self.closing().is_some() {
            return Err(Refused::Stopping);
        }
        if !self.healthy() {
            return Err(Refused::OutputFailed);
        }
        match inner.mute() {
            Mute::Unknown => return Err(Refused::MuteUnknown),
            Mute::On => return Err(Refused::Muted),
            Mute::Off => {}
        }
        self.admit_client(inner, frames)
    }

    fn admit_client(&self, inner: &Inner, frames: u32) -> Result<(), Refused> {
        #[cfg(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        ))]
        if !inner.ring_ready() {
            return Err(Refused::Signalling);
        }
        if !(1..=MAX_FRAMES).contains(&frames) {
            return Err(Refused::Length);
        }
        if inner.owner.is_none() {
            return Err(Refused::NoClient);
        }
        if inner.reconnecting() || inner.held.is_some() {
            return Err(Refused::Reconnecting);
        }
        Ok(())
    }

    fn begin(
        &self,
        inner: &mut Inner,
        frames: u32,
        word: Option<Word>,
        open: impl FnOnce() -> Option<Opening>,
    ) -> Result<(), Refused> {
        self.admit(inner, frames)?;
        if inner.phase != Phase::Idle {
            return Err(Refused::Busy);
        }
        #[cfg(feature = "announce")]
        if let Some(speaker) = self.speaker.get()
            && word.is_none()
            && !speaker.quiet()
        {
            speaker.interrupt();
            if !speaker.quiet() {
                inner.enter(None);
                inner.phase = Phase::Quieting {
                    deadline: Instant::now() + self.timing.response,
                    frames,
                };
                eprintln!(
                    "voice: run {} waits for the playback to release the output",
                    inner.run
                );
                inner.wake();
                return Ok(());
            }
        }
        if !self.healthy() {
            return Err(Refused::OutputFailed);
        }
        let paired = word.as_ref().and_then(|word| word.paired);
        let (source, audio) = match open() {
            Some(Opening { source, audio }) => (source, Some(audio)),
            None if paired.is_some() => return Err(Refused::Unsure),
            None => (
                (self.make_source)(frames).ok_or(Refused::InputClosed)?,
                None,
            ),
        };
        let current = |word: &Word| self.quiet() && self.listening_epoch(inner) == word.epoch;
        if !word.as_ref().is_none_or(current) {
            return Err(Refused::Outdated);
        }
        let woken = word.is_some();
        let commit = || {
            inner.enter(word.map(|word| word.phrase));
            inner.audio = audio;
            self.open(inner, source);
        };
        match (paired, self.timers.get()) {
            (Some(calm), Some(timers)) => {
                timers.while_calm(calm, commit).ok_or(Refused::Unsure)?;
            }
            _ => commit(),
        }
        if woken {
            eprintln!("wake: run {}", inner.run);
        }
        #[cfg(feature = "announce")]
        if let Some(speaker) = self.speaker.get() {
            speaker.interrupt();
        }
        inner.follow_capture();
        inner.wake();
        Ok(())
    }

    fn open(&self, inner: &mut Inner, source: Box<dyn AudioSource>) {
        inner.source = Some(source);
        #[cfg(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        ))]
        if let Some(ring) = &mut inner.ring {
            ring.since = Instant::now();
            ring.checked = None;
        }
        inner.phase = Phase::Starting {
            deadline: Instant::now() + self.timing.response,
        };
    }

    fn resume(&self, inner: &mut Inner, frames: u32) {
        let opened = self
            .admit(inner, frames)
            .and_then(|()| (self.make_source)(frames).ok_or(Refused::InputClosed));
        match opened {
            Ok(source) => {
                self.open(inner, source);
                inner.follow_capture();
            }
            Err(reason) => inner.settle(Phase::Idle, &format!("not started, {reason}")),
        }
    }

    #[cfg(any(
        test,
        feature = "simulated-voice-input",
        all(feature = "ul9-input", opendot_ul9)
    ))]
    pub fn captured(&self) {
        let mut inner = self.lock();
        let before = inner.phase.name();
        inner.follow_capture();
        if inner.phase.name() != before {
            inner.wake();
        }
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        feature = "simulated-voice-input",
        all(feature = "ul9-button", opendot_ul9)
    ))]
    pub(crate) fn action_press(&self) -> ActionPress {
        let inner = self.lock();
        ActionPress {
            epoch: inner.epoch,
            run: inner.run,
            idle: inner.phase == Phase::Idle,
        }
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        feature = "simulated-voice-input",
        all(feature = "ul9-button", opendot_ul9)
    ))]
    pub(crate) fn action_release(&self, press: &ActionPress) -> Result<(), Refused> {
        let mut inner = self.lock();
        inner.refuse_follow_up("the action button");
        if press.run != inner.run && inner.follow.chain > 0 && inner.phase != Phase::Idle {
            self.stop_locked(inner);
            return Err(Refused::EndedFollowUp);
        }
        if press.epoch != inner.epoch
            || press.run != inner.run
            || press.idle != (inner.phase == Phase::Idle)
        {
            return Err(Refused::Outdated);
        }
        if press.idle {
            if self.dismiss(Dismissal::Action) {
                return Err(Refused::Dismissed);
            }
            self.begin(&mut inner, MAX_FRAMES, None, || None)
        } else {
            self.stop_locked(inner);
            Ok(())
        }
    }

    #[cfg(feature = "announce")]
    pub fn media_stop(&self) {
        self.dismiss(Dismissal::MediaStop);
        if let Some(speech) = &mut self.lock().speech {
            speech.stopped = true;
        }
    }

    pub fn stop(&self) {
        self.stop_locked(self.lock());
    }

    fn stop_locked(&self, mut inner: Locked<'_>) {
        #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
        if inner.phase == Phase::Idle
            && inner.switch == Some(Mute::Off)
            && inner.mute == Mute::Unknown
        {
            inner.epoch += 1;
        }
        self.cut(&mut inner, "stopped");
        #[cfg(feature = "announce")]
        self.hush(&mut inner);
        inner.wake();
    }

    fn cut(&self, inner: &mut Inner, why: &str) {
        if self.closing().is_some() {
            inner.close();
        } else {
            inner.cancel(why);
        }
    }

    pub fn set_mute(&self, mute: Mute) {
        self.change_mute(|inner| inner.mute = mute);
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        feature = "simulated-voice-input",
        all(feature = "ul9-button", opendot_ul9)
    ))]
    pub fn set_switch(&self, mute: Mute) {
        self.change_mute(|inner| inner.switch = Some(mute));
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub fn set_ring(&self, ready: bool) {
        let mut inner = self.lock();
        inner.set_ring(ready);
        if !ready {
            inner.wake();
        }
    }

    #[cfg(all(feature = "satellite-ring", opendot_ul9))]
    pub fn clear_ring(&self) {
        let mut inner = self.lock();
        inner.ring = None;
        inner.epoch += 1;
        inner.cut_wake_audio("the ring is gone");
        inner.wake();
    }

    #[cfg(any(
        all(feature = "panel-ring", opendot_ul9),
        all(
            test,
            opendot_aloop,
            feature = "announce",
            feature = "simulated-peripherals",
            feature = "simulated-voice-input"
        )
    ))]
    pub fn verify_ring(&self, closings: u64, passed: impl FnOnce() -> bool) -> bool {
        let mut inner = self.lock();
        if self.closing().is_some() || inner.mute() != Mute::Off || inner.closings != closings {
            return false;
        }
        if passed() {
            inner.set_ring(true);
        }
        true
    }

    #[cfg(all(test, feature = "satellite-ring", opendot_ul9))]
    pub(crate) fn fail_run(&self) {
        let mut inner = self.lock();
        inner.abort("test failure");
        inner.wake();
    }

    #[cfg(all(test, feature = "satellite-ring", opendot_ul9))]
    pub(crate) fn set_responding(&self, responding: bool) {
        self.lock().responding = responding;
    }

    #[cfg(all(test, feature = "simulated-peripherals"))]
    pub fn is_drained(&self) -> bool {
        self.lock().source.is_none()
    }

    #[cfg(all(
        test,
        any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        )
    ))]
    pub fn is_confirmed(&self) -> bool {
        self.lock()
            .ring
            .as_ref()
            .is_some_and(|ring| ring.checked.is_some())
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    pub fn confirm(&self, run: u32, at: Instant) -> Confirmation {
        let mut inner = self.lock();
        if inner.run != run || !inner.capturing() {
            return Confirmation::Refused;
        }
        let now = Instant::now();
        let Some(ring) = inner.ring.as_mut().filter(|ring| ring.ready) else {
            return Confirmation::Refused;
        };
        if at < ring.since {
            return Confirmation::Stale;
        }
        let first = ring.checked.is_none();
        let since = ring.since;
        let mut confirmation = Confirmation::Fresh;
        if now >= ring.checked.unwrap_or(since) + self.timing.signal {
            inner.lose_ring("the ring was not confirmed in time");
            confirmation = Confirmation::Refused;
        } else {
            ring.checked = Some(at.min(now));
            if first {
                let kept = inner.audio.is_some();
                if let Some(source) = inner.source.as_mut().filter(|_| !kept) {
                    source.discard();
                }
                if let Phase::Streaming { started } = &mut inner.phase {
                    *started = now;
                    inner.keep_pace(now, self.timing.verdict);
                }
                let earlier = if kept {
                    "the wake word is kept for the check"
                } else {
                    "earlier audio discarded"
                };
                eprintln!(
                    "voice: run {run} blue written after {} ms, {earlier}",
                    (now - since).as_millis()
                );
            }
        }
        inner.wake();
        confirmation
    }

    #[cfg(not(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    )))]
    fn watch(&self, _: &mut Inner) -> Wait {
        Wait::default()
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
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

    #[cfg(not(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    )))]
    fn unconfirmed(&self, _: &Inner, _: Instant) -> Option<Instant> {
        None
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn unconfirmed(&self, inner: &Inner, now: Instant) -> Option<Instant> {
        let ring = inner.ring.as_ref()?;
        match ring.checked {
            Some(checked) if now < checked + self.timing.fresh => None,
            checked => Some(checked.unwrap_or(ring.since) + self.timing.signal),
        }
    }

    fn gate_timers(&self, inner: &Inner) {
        if let Some(timers) = self.timers.get() {
            timers.gate(inner.mute() == Mute::Off);
        }
    }

    fn change_mute(&self, change: impl FnOnce(&mut Inner)) {
        let mut inner = self.lock();
        let before = inner.mute();
        change(&mut inner);
        if inner.mute() != before {
            inner.epoch += 1;
        }
        self.gate_timers(&inner);
        if inner.mute() != Mute::Off {
            if before == Mute::Off {
                inner.closings += 1;
            }
            inner.refuse_follow_up("muted");
            if !inner.has_pending_early_answer() {
                self.cut(&mut inner, "muted");
            }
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
            #[cfg(feature = "announce")]
            streams: self.streams(),
            waker: Arc::new(waker),
        })
    }

    fn unsubscribe(&self, id: u64) -> io::Result<Reply> {
        let mut inner = self.lock();
        if let Some(stop) = self.lapse(&mut inner, id) {
            return Ok(Some(stop));
        }
        if inner.owned_by(id) {
            if inner.held.is_some() {
                return Ok(None);
            }
            if !inner.unanswered
                && inner.waiting.is_none()
                && self.closing().is_none()
                && matches!(
                    inner.phase,
                    Phase::Streaming { .. } | Phase::AwaitingEnd { .. }
                )
            {
                inner.held = Some(Instant::now() + self.timing.hold);
                eprintln!("voice: run {} held, the client unsubscribed", inner.run);
                return Ok(None);
            }
        }
        let Released { unanswered, open } = self.let_go(&mut inner, id, "unsubscribed", true);
        if unanswered {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "unsubscribed before the voice response",
            ));
        }
        Ok(open.then(|| (RUN_REQUEST, Vec::new())))
    }

    fn lapse(&self, inner: &mut Inner, id: u64) -> Reply {
        let until = inner.held.filter(|_| inner.owned_by(id))?;
        let cut = matches!(
            inner.phase,
            Phase::Aborting | Phase::Draining { .. } | Phase::Retiring { .. }
        );
        let over =
            cut || inner.waiting.is_some() || self.closing().is_some() || Instant::now() >= until;
        if !over {
            return None;
        }
        let released = self.let_go(inner, id, "unsubscribed", true);
        released.open.then(|| (RUN_REQUEST, Vec::new()))
    }

    fn release(&self, id: u64, why: &str, stays: bool) -> Released {
        self.let_go(&mut self.lock(), id, why, stays)
    }

    fn let_go(&self, inner: &mut Inner, id: u64, why: &str, stays: bool) -> Released {
        if !stays {
            let owes = inner.owed.len();
            inner.owed.retain(|owed| owed.link != id);
            if inner.owed.len() < owes {
                inner.lose(id, self.timing.drain);
                inner.cut_wake_audio("a connection that owed an end was lost");
                inner.wake();
            }
            inner.unreported.retain(|&link| link != id);
        }
        if inner.waiting.as_ref().is_some_and(|w| w.client.id == id) {
            inner.waiting = None;
        }
        if !inner.owned_by(id) {
            return Released::default();
        }
        let open = !inner.unanswered
            && matches!(
                inner.phase,
                Phase::Streaming { .. } | Phase::AwaitingEnd { .. } | Phase::Aborting
            );
        let unended = !inner.ended
            && !inner.unanswered
            && matches!(
                inner.phase,
                Phase::Streaming { .. }
                    | Phase::AwaitingEnd { .. }
                    | Phase::Aborting
                    | Phase::Draining { .. }
                    | Phase::Retiring { .. }
            );
        if unended {
            inner.lose(id, self.timing.drain);
        }
        if let Some(owed) = inner.owed.iter_mut().find(|owed| owed.link == id) {
            owed.until = None;
        }
        if unended && stays {
            let started = inner.started;
            let spoke = inner.spoke();
            inner.owed.push(Owed {
                link: id,
                started,
                spoke,
                until: None,
            });
        }
        #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
        {
            inner.attempt = None;
        }
        inner.held = None;
        inner.drop_run(why);
        inner.disarm("the client is gone");
        if mem::take(&mut inner.responding) && stays {
            inner.cut_answer(id);
        }
        #[cfg(feature = "announce")]
        {
            self.hush(inner);
            inner.speech = None;
        }
        #[cfg(feature = "announce-https")]
        if let Some(chooser) = self.chooser.get() {
            chooser.leave();
        }
        inner.probe = None;
        eprintln!("voice: client gone, {why}");
        inner.epoch += 1;
        inner.owner = None;
        let waiting = inner.waiting.take();
        self.released.notify_all();
        if let Some(waiting) = waiting.filter(|_| self.closing().is_none()) {
            inner.gain(waiting.client, &self.timing);
            inner.wake();
            eprintln!("voice: the waiting client is subscribed");
        }
        Released {
            unanswered: mem::take(&mut inner.unanswered),
            open,
        }
    }

    fn claim(&self, id: u64, waker: &Arc<UnixStream>, wake_audio: bool, streams: bool) -> Reply {
        #[cfg(not(feature = "announce"))]
        let _ = streams;
        let mut inner = self.lock();
        let stop = self.lapse(&mut inner, id);
        if self.closing().is_some() {
            return stop;
        }
        if inner.owned_by(id) {
            if inner.held.take().is_some() {
                if let Some(owner) = &mut inner.owner {
                    owner.wake_audio = wake_audio;
                }
                eprintln!(
                    "voice: run {} goes on, the client subscribed again",
                    inner.run
                );
            } else {
                inner.ask_wake_audio(id, wake_audio);
            }
            return stop;
        }
        let client = Client {
            id,
            wake_audio,
            #[cfg(feature = "announce")]
            streams,
            waker: Arc::clone(waker),
        };
        if inner.owner.is_none() {
            inner.epoch += 1;
            inner.gain(client, &self.timing);
            eprintln!("voice: client subscribed");
            return stop;
        }
        let since = inner
            .waiting
            .as_ref()
            .map_or_else(Instant::now, |w| w.since);
        inner.claims += 1;
        inner.waiting = Some(Waiting { client, since });
        inner.cut_wake_audio("another client wants to subscribe");
        inner.wake();
        eprintln!("voice: another client wants to subscribe, checking the current one");
        stop
    }

    fn withdraw(&self, id: u64) -> Reply {
        let mut inner = self.lock();
        let stop = if inner.held.is_some() && inner.owned_by(id) {
            let released = self.let_go(&mut inner, id, "unsubscribed", true);
            released.open.then(|| (RUN_REQUEST, Vec::new()))
        } else {
            inner.ask_wake_audio(id, false);
            if inner.owned_by(id) {
                inner.cut_wake_audio("the client no longer asks for the wake word");
            }
            None
        };
        eprintln!("voice: subscription ignored, the client does not take API audio");
        stop
    }

    fn respond(&self, id: u64, port: u64, error: bool) -> Reply {
        let mut inner = self.lock();
        if !inner.owned_by(id) {
            return None;
        }
        #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
        if (inner.matches_attempt() || inner.demand.is_some())
            && (error
                || port != 0
                || matches!(inner.phase, Phase::Requested { deadline } if Instant::now() >= deadline))
        {
            inner.attempt = None;
            inner.abort("invalid or late Assist response");
        }
        let answered = mem::take(&mut inner.unanswered);
        match inner.phase {
            Phase::Requested { .. } | Phase::Aborting | Phase::Draining { .. }
                if answered && error =>
            {
                inner.settle(Phase::Idle, "refused by the client");
                inner.failed();
            }
            Phase::Requested { .. } if port != 0 => {
                inner.abort("the client wants UDP audio");
            }
            Phase::Requested { .. } => {
                #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
                if inner.demand.is_some() {
                    let Some(source) = (self.make_source)(MAX_FRAMES) else {
                        inner.abort("the input closed before acceptance");
                        return None;
                    };
                    inner.source = Some(source);
                }
                inner.probe.take_if(|probe| !probe.sent);
                let started = Instant::now();
                inner.phase = Phase::Streaming { started };
                inner.keep_pace(started, self.timing.verdict);
                eprintln!("voice: run {} streaming", inner.run);
            }
            Phase::Streaming { .. } | Phase::AwaitingEnd { .. } if error || port != 0 => {
                inner.abort("the client took its answer back");
                #[cfg(feature = "announce")]
                self.hush(&mut inner);
            }
            Phase::Draining { .. } if answered && inner.ended => {
                inner.settle(Phase::Idle, "ended by the client");
            }
            Phase::Idle
            | Phase::Quieting { .. }
            | Phase::Starting { .. }
            | Phase::Draining { .. }
                if !error =>
            {
                return Some((RUN_REQUEST, Vec::new()));
            }
            _ => {}
        }
        None
    }

    fn pong(&self, id: u64) -> io::Result<Reply> {
        let mut inner = self.lock();
        if let Some(stop) = self.lapse(&mut inner, id) {
            return Ok(Some(stop));
        }
        if !inner.owned_by(id) {
            return Ok(None);
        }
        self.check_deadlines(&mut inner, Instant::now())?;
        let draining = matches!(inner.phase, Phase::Draining { heard: false, .. });
        if let Some(probe) = &mut inner.probe
            && probe.sent
        {
            let retry = draining && probe.before_stop;
            probe.answered = !retry;
            if retry {
                probe.before_stop = false;
                probe.since = Instant::now();
            }
            if inner.waiting.take().is_some() {
                eprintln!("voice: subscription refused, the current client answers");
            }
            if retry {
                return Ok(Some((PING_REQUEST, Vec::new())));
            }
            if draining {
                inner.phase = Phase::Draining {
                    deadline: Instant::now() + self.timing.drain,
                    heard: true,
                };
                inner.wake();
            }
        }
        Ok(None)
    }

    fn event(&self, id: u64, kind: u64, duplicate: bool) -> bool {
        let mut inner = self.lock();
        #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
        if inner.owned_by(id)
            && inner.matches_attempt()
            && (kind == EVENT_ERROR
                || matches!(inner.phase, Phase::Streaming { started } if Instant::now() >= started + self.timing.run))
        {
            inner.attempt = None;
        }
        if inner.pay(id, kind, &self.timing) || !inner.owned_by(id) {
            return false;
        }
        inner.expire(Instant::now());
        if kind == EVENT_ERROR {
            inner.disarm("an error");
        }
        if inner.phase == Phase::Idle && kind == EVENT_RUN_END && inner.find() {
            eprintln!("voice: previous pipeline ended after reconnect");
        }
        if matches!(
            inner.phase,
            Phase::Idle | Phase::Quieting { .. } | Phase::Starting { .. }
        ) {
            return false;
        }
        match kind {
            EVENT_TTS_START if inner.tts == Tts::Waiting => inner.tts = Tts::Started,
            EVENT_TTS_END if inner.tts == Tts::Started => inner.tts = Tts::Ended,
            EVENT_TTS_START | EVENT_TTS_END => return false,
            _ => {}
        }
        eprintln!("voice: run {} event {}", inner.run, event_name(kind));
        if kind == EVENT_RUN_START {
            inner.started = true;
        }
        if kind == EVENT_STT_VAD_START {
            inner.follow.spoke();
        }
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
                #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
                if inner.matches_attempt() {
                    let timely = match inner.phase {
                        Phase::Streaming { started } => Instant::now() < started + self.timing.run,
                        Phase::AwaitingEnd { deadline } => Instant::now() < deadline,
                        _ => false,
                    };
                    inner.normal_end = timely && inner.sent > 0 && inner.tts != Tts::Started;
                }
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
            (EVENT_ERROR, Phase::Requested { .. } | Phase::Streaming { .. })
                if duplicate && inner.audio.is_some() =>
            {
                let deadline = Instant::now() + self.timing.drain;
                let why = "another satellite answers";
                inner.settle(Phase::AwaitingEnd { deadline }, why);
            }
            (EVENT_ERROR, _) => inner.abort("the client reported an error"),
            (EVENT_WAKE_WORD_REJECTED, Phase::Requested { .. } | Phase::Streaming { .. })
                if inner.audio.is_some() =>
            {
                let deadline = Instant::now() + self.timing.drain;
                let why = "the client did not confirm the wake word";
                inner.settle(Phase::AwaitingEnd { deadline }, why);
            }
            (EVENT_WAKE_WORD_END, Phase::Requested { .. } | Phase::Streaming { .. }) => {
                inner.accepted = true;
                inner.verdict = None;
            }
            (
                EVENT_STT_VAD_END
                | EVENT_STT_END
                | EVENT_INTENT_START
                | EVENT_INTENT_PROGRESS
                | EVENT_TTS_START,
                Phase::Requested { .. } | Phase::Streaming { .. },
            ) => {
                let deadline = Instant::now() + self.timing.end;
                inner.settle(Phase::AwaitingEnd { deadline }, "the client heard enough");
            }
            _ => {}
        }
        #[cfg(feature = "announce")]
        if kind == EVENT_ERROR {
            self.hush(&mut inner);
        }
        #[cfg(feature = "announce")]
        if kind == EVENT_TTS_START {
            inner.expect_stream();
        }
        true
    }

    pub fn step(&self, id: u64, outlet: &mut dyn Outlet) -> io::Result<Wait> {
        let mut inner = self.lock();
        if let Some((kind, payload)) = self.lapse(&mut inner, id) {
            outlet.send(kind, &payload)?;
        }
        if !inner.owned_by(id) {
            return Ok(Wait::default());
        }
        if self.closing().is_some() {
            inner.close();
        }
        let watched = self.watch(&mut inner);
        let alive = self.probe(&mut inner, outlet)?;
        let wait = self.advance(&mut inner, outlet)?;
        let owed = inner.owed.iter().find(|owed| owed.link == id);
        let owed = owed.and_then(|owed| owed.until);
        if owed.is_some_and(|until| Instant::now() >= until) {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "no end of the pipeline from before the subscription",
            ));
        }
        let armed = inner.follow.waits_until(self.timing.drain);
        let decided = Wait {
            until: inner
                .verdict
                .into_iter()
                .chain(owed)
                .chain(armed)
                .chain(inner.held)
                .min(),
            writable: false,
        };
        Ok(wait.or(alive).or(watched).or(decided))
    }

    fn check_deadlines(&self, inner: &mut Inner, now: Instant) -> io::Result<Option<Instant>> {
        let waiting = inner.waiting.as_ref().map(|w| w.since + self.timing.claim);
        if waiting.is_some_and(|deadline| now >= deadline) {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "no answer while another voice client waits",
            ));
        }
        inner.expire(now);
        let late = |probe: &Probe| !probe.answered && now >= probe.since + self.timing.answer;
        if matches!(inner.phase, Phase::Streaming { .. }) && inner.probe.as_ref().is_some_and(late)
        {
            inner.abort("the client does not answer");
        }
        Ok(waiting)
    }

    fn probe(&self, inner: &mut Inner, outlet: &mut dyn Outlet) -> io::Result<Wait> {
        let now = Instant::now();
        let waiting = self.check_deadlines(inner, now)?;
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
                before_stop: false,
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
            #[cfg(feature = "announce")]
            if self.closing().is_none() {
                inner.follow_answer(now, self.timing.end);
                self.retry_answer(inner);
            }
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
                inner.reported(played, now);
                #[cfg(feature = "announce")]
                {
                    inner.speech = None;
                }
                let played = if played { "played" } else { "not played" };
                eprintln!("voice: {what} reported as {played}");
            }
            if self.follow_up(inner, now) {
                continue;
            }
            match inner.phase {
                Phase::Idle if inner.due().is_some() => {
                    return Ok(Wait::writable(now + self.timing.drain));
                }
                Phase::Idle => return Ok(self.limit_answer(inner, now)),
                Phase::Quieting { .. } if !self.healthy() => {
                    inner.settle(Phase::Idle, "the output failed");
                }
                Phase::Quieting { deadline, .. } if now >= deadline => {
                    inner.settle(Phase::Idle, "the playback did not release the output");
                }
                Phase::Quieting { deadline, frames } => {
                    if !self.quiet() {
                        let poll = deadline.min(now + self.timing.frame);
                        return Ok(if inner.due().is_some() {
                            Wait::writable(poll)
                        } else {
                            Wait::until(poll)
                        });
                    }
                    self.resume(inner, frames);
                }
                Phase::Starting { deadline } if now >= deadline => {
                    inner.settle(Phase::Idle, "the request could not be sent");
                    inner.failed();
                }
                Phase::Starting { deadline } => {
                    if inner.responding && inner.due().is_none() {
                        return Ok(Wait::until(deadline));
                    }
                    if inner.responding || !outlet.writable()? {
                        return Ok(Wait::writable(deadline.min(now + self.timing.frame)));
                    }
                    let mut request = run_request(inner.phrase);
                    if let (Some(word), Some(audio)) = (self.wake_word.get(), &inner.audio) {
                        request.extend(wake_fields(word, audio));
                    }
                    outlet.send(RUN_REQUEST, &request)?;
                    inner.unanswered = true;
                    inner.ended = false;
                    inner.started = false;
                    inner.tts = Tts::Waiting;
                    inner.phase = Phase::Requested {
                        deadline: now + self.timing.response,
                    };
                    eprintln!("voice: run {} requested", inner.run);
                }
                Phase::Requested { deadline } if now >= deadline => {
                    inner.abort("no response from the client");
                }
                Phase::AwaitingEnd { deadline } if now >= deadline => {
                    #[cfg(feature = "announce")]
                    if inner.speech.as_ref().is_some_and(|s| s.limit.is_some()) {
                        self.hush(inner);
                    }
                    inner.abort("no end from the client");
                }
                Phase::Requested { deadline } => {
                    return Ok(Wait::until(deadline.min(now + self.timing.frame)));
                }
                Phase::AwaitingEnd { deadline } => {
                    return Ok(Wait::until(deadline));
                }
                Phase::Streaming { started } => {
                    if self.follow_up_silent(inner, started, now) {
                        continue;
                    }
                    let live = inner.sent.saturating_sub(inner.lead);
                    let early = inner.sent - live;
                    let due = started + self.timing.frame * live;
                    let late = due + self.timing.frame * early / 2 + self.timing.lag;
                    if now < due {
                        return Ok(Wait::until(due));
                    }
                    if now >= started + self.timing.run {
                        inner.abort("the run is too long");
                        continue;
                    }
                    if inner.held.is_some() {
                        return Ok(Wait::until(started + self.timing.run));
                    }
                    if now > late {
                        inner.abort("the connection is too slow");
                        continue;
                    }
                    if let Some(limit) = self.unconfirmed(inner, now) {
                        return Ok(Wait::until(limit));
                    }
                    if !outlet.writable()? {
                        return Ok(Wait::writable(late));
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
                    if inner
                        .source
                        .as_ref()
                        .is_none_or(|source| source.capture() == Capture::Lost)
                    {
                        inner.abort("the input closed during delivery");
                        continue;
                    }
                    #[cfg(any(
                        feature = "simulated-peripherals",
                        all(feature = "panel-ring", opendot_ul9)
                    ))]
                    if self.unconfirmed(inner, Instant::now()).is_some() {
                        inner.lose_ring("ring confirmation expired during input");
                        continue;
                    }
                    self.check_deadlines(inner, Instant::now())?;
                    if !matches!(inner.phase, Phase::Streaming { .. }) {
                        continue;
                    }
                    let held = inner.holds_wake_audio();
                    outlet.send(AUDIO, &message)?;
                    if matches!(read, Supply::Frame) {
                        inner.sent += 1;
                        if held && !inner.holds_wake_audio() {
                            eprintln!("voice: run {} wake word handed over", inner.run);
                        }
                        let live = inner.sent.saturating_sub(inner.lead);
                        return Ok(Wait::until(started + self.timing.frame * live));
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
                            before_stop: false,
                        });
                        probe.before_stop = probe.sent;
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
                    if inner.started {
                        let deadline = now + self.timing.retire;
                        inner.phase = Phase::Retiring { deadline };
                        eprintln!(
                            "voice: run {} no end after the stop, the pipeline was started, waiting",
                            inner.run
                        );
                        continue;
                    }
                    return Err(io::Error::new(
                        ErrorKind::TimedOut,
                        "no start or end of the accepted run after the stop",
                    ));
                }
                Phase::Retiring { deadline } if now >= deadline => {
                    return Err(io::Error::new(
                        ErrorKind::TimedOut,
                        "no end of the started pipeline after the stop",
                    ));
                }
                Phase::Retiring { deadline } if inner.due().is_some() => {
                    return Ok(Wait::writable(deadline));
                }
                Phase::Retiring { deadline } => return Ok(Wait::until(deadline)),
                Phase::Draining { deadline, .. } if inner.due().is_some() => {
                    return Ok(Wait::writable(deadline));
                }
                Phase::Draining { deadline, .. } => return Ok(Wait::until(deadline)),
            }
        }
    }
}

#[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
impl Voice {
    pub(crate) fn with_request(
        &self,
        press: &ActionPress,
        send: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let inner = self.guard();
        if !self.eligible(&inner, press) {
            return Err("Assist request expired".into());
        }
        send()
    }

    pub(crate) fn notify_running(
        &self,
        send: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let inner = self.guard();
        if self.closing().is_some() || !inner.matches_attempt() {
            return Err("Assist cancelled".into());
        }
        if inner.capture == Capture::Running && matches!(inner.phase, Phase::Streaming { .. }) {
            send()?;
            eprintln!("voice: run {} ready to speak", inner.run);
        }
        Ok(())
    }

    pub(crate) fn completed(&self) -> Result<bool, String> {
        let inner = self.guard();
        if self.closing().is_some() || !inner.matches_attempt() {
            return Err("Assist client lost".into());
        }
        match inner.phase {
            Phase::AwaitingEnd { deadline } if Instant::now() < deadline => Ok(false),
            Phase::Idle if inner.normal_end => Ok(!inner.responding),
            _ => Err("Assist did not complete".into()),
        }
    }

    pub(crate) fn flushed(&self, id: u64) {
        let mut inner = self.lock();
        if inner.matches_attempt()
            && inner.owned_by(id)
            && inner.normal_end
            && !inner.responding
            && inner.phase == Phase::Idle
        {
            inner.delivered = true;
        }
    }

    pub(crate) fn wait_supervised(
        &self,
        mut check: impl FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        let deadline = self.closing().ok_or("Assist is still running")? + CLOSE_MARGIN;
        let mut inner = self.guard();
        let mut result = check();
        while inner.owner.is_some() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("Assist did not stop in time".into());
            }
            (inner, _) = self
                .released
                .wait_timeout(inner, remaining.min(Duration::from_millis(10)))
                .unwrap_or_else(PoisonError::into_inner);
            result = result.and(check());
        }
        result?;
        if !inner.delivered {
            return Err("Assist delivery failed".into());
        }
        Ok(())
    }

    fn eligible(&self, inner: &Inner, press: &ActionPress) -> bool {
        self.closing().is_none()
            && self.healthy()
            && press.idle
            && inner.phase == Phase::Idle
            && inner.epoch == press.epoch
            && inner.run == press.run
            && inner.switch == Some(Mute::Off)
            && inner.mute == Mute::Unknown
            && self.admit_client(inner, MAX_FRAMES).is_ok()
    }

    pub(crate) fn current_request(&self, press: &ActionPress) -> bool {
        self.eligible(&self.guard(), press)
    }

    pub(crate) fn qualify(
        &self,
        press: &ActionPress,
        until: Instant,
        supervised: bool,
    ) -> Result<(), Refused> {
        let mut inner = self.lock();
        if !self.eligible(&inner, press) {
            return Err(Refused::Outdated);
        }
        if self.closing().is_some() || Instant::now() >= until {
            return Err(Refused::Outdated);
        }
        inner.mute = Mute::Off;
        self.gate_timers(&inner);
        inner.enter(None);
        if supervised {
            inner.attempt = inner.owner.as_ref().map(|owner| (owner.id, inner.run));
        }
        inner.demand = Some(if supervised {
            Demand::Supervised
        } else {
            Demand::Ordinary
        });
        inner.phase = Phase::Starting {
            deadline: Instant::now() + self.timing.response,
        };
        inner.wake();
        Ok(())
    }

    pub(crate) fn needs_audio(&self) -> bool {
        let inner = self.guard();
        self.closing().is_none()
            && inner.reserved()
            && inner.demand.is_some()
            && inner.mute() == Mute::Off
    }

    pub(crate) fn retire_input(&self) {
        let mut inner = self.lock();
        if inner.reserved() {
            inner.abort("capture stopped");
            inner.wake();
        }
        if inner.mute == Mute::Off {
            inner.closings += 1;
        }
        inner.mute = Mute::Unknown;
        self.gate_timers(&inner);
        inner.epoch += 1;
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
    #[cfg(feature = "announce")]
    streams: bool,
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

    pub fn features(&self) -> u64 {
        #[cfg(feature = "announce")]
        if self.streams {
            return self.voice.features() | FEATURE_SPEAKER;
        }
        self.voice.features()
    }

    pub fn streams(&self) -> bool {
        #[cfg(feature = "announce")]
        return self.streams;
        #[cfg(not(feature = "announce"))]
        false
    }

    pub fn receive(&self, kind: u32, payload: &[u8]) -> io::Result<Reply> {
        match kind {
            SUBSCRIBE_REQUEST => {
                let [subscribe, flags] = numbers(payload, [1, 2])?;
                if subscribe == 0 {
                    return self.voice.unsubscribe(self.id);
                }
                if flags & SUBSCRIBE_API_AUDIO == 0 {
                    return Ok(self.voice.withdraw(self.id));
                }
                let wake_audio =
                    flags & SUBSCRIBE_WAKE_WORD_AUDIO != 0 && self.voice.wake_word.get().is_some();
                Ok(self
                    .voice
                    .claim(self.id, &self.waker, wake_audio, self.streams()))
            }
            RUN_RESPONSE => {
                let [port, error] = numbers(payload, [1, 2])?;
                Ok(self.voice.respond(self.id, port, error != 0))
            }
            EVENT_RESPONSE => {
                let [event] = numbers(payload, [1])?;
                if event == EVENT_INTENT_PROGRESS
                    && event_data(payload, b"tts_start_streaming")? != Some(b"1")
                {
                    return Ok(None);
                }
                #[cfg(feature = "announce")]
                if matches!(event, EVENT_STREAM_START | EVENT_STREAM_END) {
                    self.voice.stream_mark(self.id, event);
                    return Ok(None);
                }
                let duplicate = event == EVENT_ERROR
                    && self.voice.wake_word.get().is_some()
                    && is_duplicate(payload)?;
                if !self.voice.event(self.id, event, duplicate) {
                    return Ok(None);
                }
                #[cfg(feature = "announce")]
                if event == EVENT_INTENT_END {
                    let asks_back = event_data(payload, b"continue_conversation")? == Some(b"1");
                    self.voice.intent_ended(self.id, asks_back);
                }
                #[cfg(feature = "announce-https")]
                if matches!(event, EVENT_RUN_START | EVENT_TTS_END) {
                    self.voice.learn(self.id, payload)?;
                }
                #[cfg(feature = "announce")]
                match event {
                    EVENT_RUN_START => self.voice.keep_url(self.id, payload)?,
                    EVENT_INTENT_PROGRESS if !self.streams => {
                        self.voice.answer_early(self.id, self.order());
                    }
                    EVENT_TTS_END => self.voice.answer(self.id, payload, self.order())?,
                    _ => {}
                }
                Ok(None)
            }
            #[cfg(feature = "announce")]
            AUDIO if self.streams => self.voice.stream_audio(self.id, payload).map(|()| None),
            PING_RESPONSE => self.voice.pong(self.id),
            timers::EVENT => self.voice.timer(self.id, payload).map(|()| None),
            #[cfg(feature = "announce")]
            ANNOUNCE_REQUEST => self.voice.announce(self.id, payload, self.order()),
            CONFIGURATION_REQUEST => Ok(Some((CONFIGURATION_RESPONSE, self.voice.configuration()))),
            SET_CONFIGURATION => self.voice.configure(self.id, payload).map(|()| None),
            _ => Ok(None),
        }
    }
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        self.voice.release(self.id, "disconnected", false);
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

fn event_data<'a>(payload: &'a [u8], wanted: &[u8]) -> io::Result<Option<&'a [u8]>> {
    let mut found = None;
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
        if name == wanted {
            found = Some(value);
        }
    }
    Ok(found)
}

fn is_duplicate(payload: &[u8]) -> io::Result<bool> {
    Ok(event_data(payload, b"code")? == Some(DUPLICATE_WAKE))
}

#[cfg(feature = "announce")]
fn answer_url(payload: &[u8]) -> io::Result<Option<&str>> {
    let url = event_data(payload, b"url")?;
    Ok(url
        .and_then(|url| std::str::from_utf8(url).ok())
        .filter(|url| !url.is_empty()))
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

pub fn is_stop(kind: u32, payload: &[u8]) -> bool {
    kind == RUN_REQUEST && payload.is_empty()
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

fn wake_fields(word: &WakeWord, audio: &WakeAudio) -> Vec<u8> {
    Message::default()
        .string(6, word.id)
        .uint(7, u64::from(audio.bytes))
        .float(8, f32::from(audio.probability) / 255.0)
        .float(9, f32::from(audio.cutoff) / 255.0)
        .into_bytes()
}

fn event_name(kind: u64) -> &'static str {
    match kind {
        EVENT_ERROR => "error",
        EVENT_RUN_START => "run-start",
        EVENT_RUN_END => "run-end",
        EVENT_STT_START => "stt-start",
        EVENT_STT_END => "stt-end",
        EVENT_INTENT_START => "intent-start",
        6 => "intent-end",
        EVENT_TTS_START => "tts-start",
        EVENT_TTS_END => "tts-end",
        9 => "wake-word-start",
        EVENT_WAKE_WORD_END => "wake-word-end",
        11 => "stt-vad-start",
        EVENT_STT_VAD_END => "stt-vad-end",
        EVENT_WAKE_WORD_REJECTED => "wake-word-rejected",
        98 => "tts-stream-start",
        99 => "tts-stream-end",
        EVENT_INTENT_PROGRESS => "intent-progress",
        _ => "unknown",
    }
}

fn command(voice: &Voice, line: &str) -> Result<(), String> {
    if voice.closing().is_some() {
        return Err(Refused::Stopping.to_string());
    }
    let words: Vec<_> = line.split_whitespace().collect();
    match words[..] {
        [] => return Ok(()),
        ["start"] => voice.start(DEFAULT_FRAMES).map_err(|e| e.to_string())?,
        ["start", frames] => {
            let frames = frames.parse().map_err(|_| Refused::Length.to_string())?;
            voice.start(frames).map_err(|e| e.to_string())?;
        }
        ["stop"] => {
            voice.stop();
            voice.dismiss(Dismissal::Console);
        }
        ["dismiss"] => {
            if !voice.dismiss(Dismissal::Console) {
                return Err("no timer rings".into());
            }
        }
        ["timers"] => {
            let timers = voice.timers.get().ok_or("the timers are off")?;
            eprintln!("timers: {}", timers.describe());
            return Ok(());
        }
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
pub(crate) mod tests {
    use super::*;
    use crate::api::{
        Config, Server,
        tests::{
            KEY, NoiseClient, identity, noise_config, start, start_counted, wait_for_free_slots,
        },
    };
    use std::{
        collections::HashSet,
        net::{SocketAddr, TcpStream},
        sync::atomic::AtomicUsize,
        thread,
    };

    const HELLO: u16 = 1;
    const DISCONNECT: u16 = 5;
    const PING: u16 = 7;
    const PONG: u32 = 8;
    const DEVICE_INFO: u16 = 9;

    pub(crate) fn timing() -> Timing {
        Timing {
            frame: Duration::from_millis(5),
            response: Duration::from_secs(5),
            end: Duration::from_secs(5),
            retire: Duration::from_secs(5),
            #[cfg(feature = "announce")]
            early: Duration::from_secs(20),
            drain: Duration::from_secs(5),
            lag: Duration::from_secs(5),
            probe: Duration::from_millis(20),
            answer: Duration::from_secs(5),
            claim: Duration::from_secs(5),
            silence: Duration::from_secs(5),
            run: Duration::from_secs(30),
            close: Duration::from_secs(5),
            verdict: Duration::from_secs(5),
            speech: Duration::from_secs(5),
            unreported: Duration::from_secs(5),
            hold: Duration::from_secs(5),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            signal: Duration::from_millis(500),
            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            fresh: Duration::from_millis(250),
        }
    }

    pub(crate) fn serve(timing: Timing) -> (Arc<Voice>, SocketAddr) {
        let voice = Arc::new(Voice::with_timing(timing));
        let mut config = noise_config();
        config.voice = Some(Arc::clone(&voice));
        (voice, start(config))
    }

    pub(crate) fn connect(addr: SocketAddr) -> NoiseClient {
        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        client.send(HELLO, &[]);
        client.expect(2);
        client
    }

    pub(crate) fn subscribe(client: &mut NoiseClient, flags: u64) {
        let request = Message::default().bool(1, true).uint(2, flags);
        client.send(SUBSCRIBE_REQUEST as u16, &request.into_bytes());
        sync(client);
    }

    pub(crate) fn sync(client: &mut NoiseClient) {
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

    #[cfg(feature = "announce")]
    fn tts_end(client: &mut NoiseClient, name: &str, value: &[u8]) {
        let data = Message::default().string(1, name).bytes(2, value);
        let event = Message::default()
            .uint(1, EVENT_TTS_END)
            .bytes(2, &data.into_bytes());
        client.send(EVENT_RESPONSE as u16, &event.into_bytes());
    }

    #[cfg(all(opendot_aloop, feature = "announce", feature = "simulated-voice-input"))]
    pub(crate) fn tts_answer(client: &mut NoiseClient, url: &str) {
        event(client, EVENT_TTS_START);
        tts_end(client, "url", url.as_bytes());
        end_run(client);
    }

    #[cfg(feature = "simulated-voice-input")]
    pub(crate) fn end_run(client: &mut NoiseClient) {
        event(client, EVENT_RUN_END);
    }

    pub(crate) fn accept(client: &mut NoiseClient) {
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

    pub(crate) fn audio(payload: &[u8]) -> Option<Vec<u8>> {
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

    pub(crate) fn wait_phase(voice: &Voice, phase: &str) {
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

    pub(crate) fn expect_silence(client: &mut NoiseClient) {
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

    fn finish_lost_run(voice: &Voice, client: &mut NoiseClient) {
        assert_eq!(voice.start(1), Err(Refused::Reconnecting));
        assert!(voice.listening().is_none());
        event(client, EVENT_RUN_END);
        sync(client);
        assert!(!voice.status().reconnecting);
    }

    fn await_reconnect_timeout(voice: &Voice) {
        let until = voice.lock().losses.last().unwrap().until;
        assert!(until <= Instant::now() + voice.timing.drain);
        thread::sleep(until.saturating_duration_since(Instant::now()));
        assert!(!voice.status().reconnecting);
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
            event(&mut client, EVENT_RUN_START);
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
        event(&mut client, EVENT_RUN_END);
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
        finish_lost_run(&voice, &mut client);
        full_run(&voice, &mut client, 2);
    }

    #[test]
    fn a_stalled_client_that_is_lost_frees_the_voice() {
        let mut quick = timing();
        quick.frame = Duration::from_micros(100);
        quick.lag = Duration::from_millis(200);
        quick.drain = Duration::from_millis(100);
        quick.silence = Duration::from_secs(60);
        let (voice, addr, clients) = stalling(Duration::from_secs(60), quick);
        for cut_first in [false, true] {
            let mut client = stall(&voice, addr);
            client.expect(AUDIO);
            if cut_first {
                check_cut(&voice);
            }
            drop(client);
            wait_for_free_slots(&clients);
            assert!(!voice.status().subscribed);
            assert_eq!(voice.status().phase, "idle");
            await_reconnect_timeout(&voice);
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
    fn cancellation_notice_survives_unmute_and_refusal_until_admission() {
        let (voice, _, mut client) = ready(timing());
        let diagnostics = Arc::new(crate::diagnostics::Diagnostics::notice_only());
        let publisher = Arc::clone(&diagnostics);
        assert!(voice.observe(move |notice| publisher.publish_notice(notice)));
        cut(&voice, &mut client, |voice| voice.set_mute(Mute::On));
        let mut link = diagnostics.attach().unwrap();
        link.subscribe();
        let (revision, report) = link.pending().unwrap();
        assert!(report.notice);
        link.reported(revision);
        assert_eq!(voice.start(1), Err(Refused::Muted));
        voice.set_mute(Mute::Off);
        assert!(link.pending().is_none());
        voice.start(1).unwrap();
        assert!(!link.pending().unwrap().1.notice);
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

    fn timed(
        voice: &Voice,
    ) -> (
        Arc<crate::timers::Timers>,
        Arc<crate::timers::tests::FakeChimer>,
    ) {
        let (timers, chimer) = crate::timers::tests::service(crate::timers::RING_LIMIT);
        assert!(voice.set_timers(Arc::clone(&timers)));
        assert!(!voice.set_timers(Arc::clone(&timers)));
        (timers, chimer)
    }

    fn timer_event(client: &mut NoiseClient, kind: u64, id: &str, left: u64) {
        let payload = crate::timers::tests::message(kind, id, "", left, left, kind < 2);
        client.send(crate::timers::EVENT as u16, &payload);
        sync(client);
    }

    #[test]
    fn timers_are_offered_only_when_they_are_kept() {
        let (voice, _, mut client) = ready(timing());
        assert_eq!(voice.features(), 5);
        timer_event(&mut client, 3, "a", 0);
        assert_eq!(command(&voice, "timers"), Err("the timers are off".into()));
        timed(&voice);
        assert_eq!(voice.features(), 13);
        client.send(DEVICE_INFO, &[]);
        let info = client.expect(10);
        assert!(Fields::new(&info).any(|f| matches!(f, Ok((17, Value::Varint(13))))));
    }

    #[test]
    fn a_timer_is_kept_while_the_client_is_away() {
        let (voice, addr, mut client) = ready(timing());
        let (timers, _) = timed(&voice);
        timer_event(&mut client, 0, "a", 600);
        timer_event(&mut client, 0, "b", 1);
        assert!(timers.describe().starts_with("2 running"));
        drop(client);
        crate::timers::tests::wait("the end", || {
            timers
                .describe()
                .starts_with("1 running, 0 paused, 1 ringing")
        });
        let mut client = connect(addr);
        timer_event(&mut client, 2, "a", 0);
        assert!(timers.describe().starts_with("1 running"));
        subscribe(&mut client, 4);
        timer_event(&mut client, 2, "a", 0);
        timer_event(&mut client, 3, "b", 0);
        assert!(
            timers
                .describe()
                .starts_with("0 running, 0 paused, 1 ringing")
        );
        assert_eq!(command(&voice, "dismiss"), Ok(()));
        assert_eq!(command(&voice, "dismiss"), Err("no timer rings".into()));
    }

    #[test]
    fn a_bad_timer_event_does_not_end_the_connection_and_a_broken_one_does() {
        let (voice, _, mut client) = ready(timing());
        let (timers, _) = timed(&voice);
        timer_event(&mut client, 9, "a", 5);
        timer_event(&mut client, 0, "", 5);
        assert!(timers.describe().starts_with("0 running"));
        full_run(&voice, &mut client, 2);
        client.send(crate::timers::EVENT as u16, &[0x12, 200]);
        assert!(client.receive().is_none());
    }

    #[test]
    fn a_ringing_timer_follows_the_microphone_mute() {
        let (voice, _, mut client) = ready(timing());
        let (timers, chimer) = timed(&voice);
        timer_event(&mut client, 3, "a", 0);
        crate::timers::tests::wait("the melody", || !chimer.sounds().is_empty());
        #[cfg(feature = "announce")]
        assert!(voice.engaged());
        for (count, mute) in [(1, Mute::On), (2, Mute::Unknown)] {
            voice.set_mute(mute);
            #[cfg(feature = "announce")]
            assert!(!voice.engaged());
            assert_eq!(chimer.silenced.lock().unwrap().len(), count);
            assert_eq!(timers.light(Instant::now()), crate::timers::Light::None);
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(chimer.sounds().len(), count);
            voice.set_mute(Mute::Off);
            crate::timers::tests::wait("the melody again", || chimer.sounds().len() > count);
            assert_ne!(timers.light(Instant::now()), crate::timers::Light::None);
        }
        voice.set_mute(Mute::On);
        assert_eq!(command(&voice, "stop"), Ok(()));
        assert!(timers.describe().contains("0 ringing"));
        voice.set_mute(Mute::Off);
        #[cfg(feature = "announce")]
        assert!(!voice.engaged());
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        feature = "simulated-voice-input",
        all(feature = "ul9-button", opendot_ul9)
    ))]
    #[test]
    fn the_action_button_silences_a_timer_before_it_starts_a_run() {
        let (voice, _, mut client) = ready(timing());
        let (timers, _) = timed(&voice);
        timer_event(&mut client, 0, "a", 600);
        timer_event(&mut client, 3, "b", 0);
        let press = voice.action_press();
        assert_eq!(voice.action_release(&press), Err(Refused::Dismissed));
        assert!(
            timers
                .describe()
                .starts_with("1 running, 0 paused, 0 ringing")
        );
        expect_silence(&mut client);
        let press = voice.action_press();
        assert_eq!(voice.action_release(&press), Ok(()));
        accept(&mut client);
        let payload = crate::timers::tests::message(3, "c", "", 0, 0, false);
        timers.receive(crate::timers::decode(&payload).unwrap().unwrap());
        assert!(voice.occupied());
        let press = voice.action_press();
        assert_eq!(voice.action_release(&press), Ok(()));
        assert!(timers.describe().contains("1 ringing"));
    }

    #[cfg(feature = "simulated-voice-input")]
    #[test]
    fn the_wake_word_silences_a_timer_before_it_starts_a_run() {
        let (voice, _, mut client) = ready(timing());
        let (timers, _) = timed(&voice);
        timer_event(&mut client, 3, "a", 0);
        let heard = voice.listening().unwrap();
        assert_eq!(voice.wake(heard, "okay nabu"), Err(Refused::Dismissed));
        assert!(timers.describe().contains("0 ringing"));
        assert_eq!(voice.wake(heard, "okay nabu"), Ok(()));
        assert_eq!(client.expect(RUN_REQUEST), run_request(Some("okay nabu")));
    }

    #[test]
    fn slow_cancellation_keeps_the_next_run_out_of_the_old_pipeline() {
        for before_answer in [true, false] {
            let mut quick = timing();
            quick.drain = Duration::from_millis(100);
            let (voice, _, mut client) = ready(quick);
            voice.start(MAX_FRAMES).unwrap();
            client.expect(RUN_REQUEST);
            if before_answer {
                event(&mut client, 1);
            }
            answer(&mut client, 0, false);
            client.expect(AUDIO);
            if !before_answer {
                event(&mut client, 1);
            }
            voice.stop();
            while client.receive().unwrap().0 == AUDIO {}
            sync(&mut client);
            thread::sleep(Duration::from_millis(300));
            expect_silence(&mut client);
            check_cut(&voice);
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            full_run(&voice, &mut client, 5);
        }
    }

    #[test]
    fn missing_end_of_a_started_pipeline_retires_the_connection() {
        let mut quick = timing();
        quick.drain = Duration::from_millis(100);
        quick.retire = Duration::from_millis(400);
        let (voice, addr, mut client) = ready(quick);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        event(&mut client, 1);
        let asked = Instant::now();
        voice.set_mute(Mute::On);
        while client.receive().unwrap().0 == AUDIO {}
        sync(&mut client);
        assert!(client.receive().is_none());
        assert!(asked.elapsed() >= Duration::from_millis(500));
        assert!(asked.elapsed() < voice.timing.end, "{:?}", asked.elapsed());
        wait_phase(&voice, "idle");
        voice.set_mute(Mute::Off);
        assert_eq!(voice.start(1), Err(Refused::NoClient));
        let mut next = connect(addr);
        subscribe(&mut next, 4);
        let until = voice.lock().losses.last().unwrap().until;
        assert!(until <= Instant::now() + voice.timing.drain);
        thread::sleep(until.saturating_duration_since(Instant::now()));
        full_run(&voice, &mut next, 5);
    }

    #[test]
    fn an_accepted_run_without_start_or_end_retires_the_connection() {
        type Act = fn(&Voice);
        let cases: [(bool, Act); 3] = [
            (true, Voice::stop),
            (false, Voice::stop),
            (false, |voice| voice.set_mute(Mute::On)),
        ];
        for (before_response, act) in cases {
            let mut quick = timing();
            quick.drain = Duration::from_millis(100);
            quick.retire = Duration::from_secs(30);
            let (voice, addr, mut client) = ready(quick);
            voice.start(MAX_FRAMES).unwrap();
            assert_eq!(client.expect(RUN_REQUEST), run_request(None));
            if !before_response {
                client.send(RUN_RESPONSE as u16, &[]);
                client.expect(AUDIO);
            }
            let asked = Instant::now();
            act(&voice);
            while client.receive().unwrap().0 == AUDIO {}
            if before_response {
                answer(&mut client, 0, false);
                assert!(client.expect(RUN_REQUEST).is_empty());
            }
            assert!(client.receive().is_none());
            assert!(
                asked.elapsed() < Duration::from_secs(2),
                "{:?}",
                asked.elapsed()
            );
            wait_phase(&voice, "idle");
            assert!(!voice.status().subscribed);
            voice.set_mute(Mute::Off);
            assert_eq!(voice.start(1), Err(Refused::NoClient));
            let mut next = connect(addr);
            subscribe(&mut next, 4);
            await_reconnect_timeout(&voice);
            full_run(&voice, &mut next, 5);
        }
    }

    #[test]
    fn a_start_inside_the_drain_keeps_the_run_waiting_for_its_end() {
        let mut quick = timing();
        quick.drain = Duration::from_millis(300);
        quick.retire = Duration::from_secs(30);
        let (voice, _, mut client) = ready(quick);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        voice.stop();
        while client.receive().unwrap().0 == AUDIO {}
        sync(&mut client);
        event(&mut client, EVENT_RUN_START);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(voice.lock().phase, Phase::Retiring { .. }) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(300));
        assert_eq!(voice.start(1), Err(Refused::Busy));
        expect_silence(&mut client);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");
        full_run(&voice, &mut client, 5);
    }

    #[test]
    fn a_refused_run_after_the_stop_keeps_the_connection() {
        let mut quick = timing();
        quick.drain = Duration::from_millis(100);
        let (voice, _, mut client) = ready(quick);
        voice.start(MAX_FRAMES).unwrap();
        assert_eq!(client.expect(RUN_REQUEST), run_request(None));
        voice.stop();
        assert!(client.expect(RUN_REQUEST).is_empty());
        answer(&mut client, 0, true);
        wait_phase(&voice, "idle");
        thread::sleep(Duration::from_millis(300));
        expect_silence(&mut client);
        assert!(voice.status().subscribed);
        full_run(&voice, &mut client, 5);
    }

    #[test]
    fn closing_while_retiring_does_not_wait_for_the_end() {
        let mut quick = timing();
        quick.drain = Duration::from_millis(100);
        quick.retire = Duration::from_secs(30);
        quick.close = Duration::from_secs(30);
        let (voice, _, mut client) = ready(quick);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        event(&mut client, EVENT_RUN_START);
        voice.stop();
        while client.receive().unwrap().0 == AUDIO {}
        sync(&mut client);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(voice.lock().phase, Phase::Retiring { .. }) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        let asked = Instant::now();
        voice.close();
        expect_close(&mut client);
        check_closed(&voice, asked, PROMPT);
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
        assert!(!voice.lock().notice);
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
        client.expect(AUDIO);
        event(&mut client, EVENT_TTS_START);
        wait_phase(&voice, "awaiting the end");
        drop(client);
        wait_phase(&voice, "idle");
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        expect_silence(&mut client);
        finish_lost_run(&voice, &mut client);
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
    fn the_waits_for_the_end_of_a_run_by_default() {
        assert_eq!(Timing::default().end, Duration::from_secs(180));
        assert_eq!(Timing::default().retire, Duration::from_secs(60));
    }

    #[cfg(feature = "announce")]
    #[test]
    fn the_run_response_and_end_limits_fit_into_the_music_hold() {
        let timing = Timing::default();
        let held = timing.run + timing.response + timing.end;
        assert!(held < crate::announce::Pace::default().hold, "{held:?}");
    }

    #[test]
    fn an_answer_after_more_than_a_minute_is_still_taken() {
        let mut patient = timing();
        patient.end = Timing::default().end;
        let (voice, _, mut client) = ready(patient);
        voice.start(1).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        client.expect(AUDIO);
        event(&mut client, EVENT_STT_VAD_END);
        sync(&mut client);
        match &mut voice.lock().phase {
            Phase::AwaitingEnd { deadline } => *deadline -= Duration::from_secs(61),
            other => panic!("{}", other.name()),
        }
        sync(&mut client);
        expect_silence(&mut client);
        event(&mut client, EVENT_RUN_END);
        wait_phase(&voice, "idle");
        assert!(voice.status().subscribed);
        full_run(&voice, &mut client, 5);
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
        assert!(client.receive().is_none());
        wait_phase(&voice, "idle");
        assert!(!voice.status().subscribed);
        let mut client = connect(addr);
        subscribe(&mut client, 4);
        await_reconnect_timeout(&voice);
        full_run(&voice, &mut client, 5);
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
        finish_lost_run(&voice, &mut client);
        full_run(&voice, &mut client, 5);

        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.send(DISCONNECT, &[]);
        while client.receive().unwrap().0 != 6 {}
        assert!(client.receive().is_none());
        wait_phase(&voice, "idle");
        assert!(!voice.status().subscribed);
    }

    fn reconnect_during_speech() -> (Arc<Voice>, SocketAddr, NoiseClient, u64) {
        let (voice, addr, mut first) = ready(timing());
        let heard = voice.listening().unwrap();
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut first);
        event(&mut first, EVENT_RUN_START);
        first.expect(AUDIO);
        while !voice.lock().started {
            first.expect(AUDIO);
        }
        drop(first);
        wait_phase(&voice, "idle");
        let mut next = connect(addr);
        subscribe(&mut next, 4);
        (voice, addr, next, heard)
    }

    #[test]
    fn a_pre_mute_ping_cannot_confirm_the_stop_or_skip_the_reconnect_wait() {
        for answer_stop in [false, true] {
            let (voice, addr, mut first) = ready(timing());
            first.answers_pings = false;
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut first);
            event(&mut first, EVENT_RUN_START);
            let mut ping = false;
            loop {
                match first.receive().unwrap().0 {
                    PING_REQUEST => ping = true,
                    AUDIO if ping && voice.lock().started => break,
                    AUDIO => (),
                    kind => panic!("unexpected message {kind}"),
                }
            }
            voice.set_mute(Mute::On);
            wait_phase(&voice, "draining");
            first.send(PONG as u16, &[]);
            loop {
                match first.receive().unwrap() {
                    (AUDIO, _) => (),
                    (RUN_REQUEST, payload) => break assert!(payload.is_empty()),
                    other => panic!("{other:?}"),
                }
            }
            assert!(first.expect(PING_REQUEST).is_empty());
            assert!(matches!(
                voice.lock().phase,
                Phase::Draining { heard: false, .. }
            ));
            if answer_stop {
                first.send(PONG as u16, &[]);
                sync(&mut first);
                assert!(matches!(
                    voice.lock().phase,
                    Phase::Draining { heard: true, .. }
                ));
            }
            drop(first);
            wait_phase(&voice, "idle");
            let mut next = connect(addr);
            subscribe(&mut next, 4);
            assert_eq!(voice.start(2), Err(Refused::Muted));
            voice.set_mute(Mute::Off);
            assert_eq!(voice.start(2), Err(Refused::Reconnecting));
            event(&mut next, EVENT_RUN_END);
            sync(&mut next);
            full_run(&voice, &mut next, 3);
        }
    }

    #[test]
    fn reconnect_waits_for_the_previous_pipeline_without_sending_audio() {
        let (voice, addr, mut next, heard) = reconnect_during_speech();
        assert_eq!(voice.listening(), None);
        assert_eq!(voice.wake(heard, "Okay Nabu"), Err(Refused::Outdated));
        assert_eq!(voice.start(2), Err(Refused::Reconnecting));
        let mut other = connect(addr);
        event(&mut other, EVENT_RUN_END);
        sync(&mut other);
        for kind in [
            EVENT_STT_END,
            EVENT_INTENT_START,
            EVENT_TTS_START,
            EVENT_TTS_END,
        ] {
            event(&mut next, kind);
        }
        sync(&mut next);
        assert_eq!(voice.start(2), Err(Refused::Reconnecting));
        assert_eq!(voice.status().run, 1);
        assert!(voice.lock().source.is_none());
        event(&mut next, EVENT_RUN_END);
        sync(&mut next);
        assert!(voice.listening().is_some());
        assert_eq!(voice.wake(heard, "Okay Nabu"), Err(Refused::Outdated));
        full_run(&voice, &mut next, 3);
    }

    #[test]
    fn reconnect_without_an_end_does_not_extend_the_wait_on_another_disconnect() {
        let (voice, addr, next, _) = reconnect_during_speech();
        let until = voice.lock().losses.last().unwrap().until;
        drop(next);
        let limit = Instant::now() + Duration::from_secs(5);
        while voice.status().subscribed {
            assert!(Instant::now() < limit);
            thread::sleep(Duration::from_millis(1));
        }
        let mut third = connect(addr);
        subscribe(&mut third, 4);
        assert_eq!(voice.lock().losses.last().unwrap().until, until);
        assert_eq!(voice.start(2), Err(Refused::Reconnecting));
        voice.lock().losses.last_mut().unwrap().until = Instant::now();
        assert!(voice.listening().is_some());
        full_run(&voice, &mut third, 3);
    }

    #[test]
    fn unsubscribe_ends_the_run() {
        let mut short = timing();
        short.hold = Duration::from_millis(50);
        let (voice, _, mut client) = ready(short);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        client.send(SUBSCRIBE_REQUEST as u16, &[]);
        loop {
            let (kind, payload) = client.receive().unwrap();
            if kind == RUN_REQUEST {
                assert!(payload.is_empty());
                break;
            }
        }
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
        finish_lost_run(&voice, &mut second);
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
        finish_lost_run(&voice, &mut new);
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
        finish_lost_run(&voice, &mut client);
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

        #[cfg(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        ))]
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

        #[cfg(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        ))]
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

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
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

        #[cfg(all(feature = "panel-ring", opendot_ul9))]
        #[test]
        fn a_ring_is_armed_only_while_unmuted_unchanged_and_open() {
            let (voice, _, _client) = ready(timing());
            voice.set_mute(Mute::Off);
            voice.set_ring(false);
            let closings = voice.status().closings;
            assert!(voice.verify_ring(closings, || false));
            assert!(!voice.status().ready);
            voice.set_mute(Mute::On);
            assert!(!voice.verify_ring(closings, || panic!()));
            voice.set_mute(Mute::Unknown);
            assert!(!voice.verify_ring(closings, || panic!()));
            voice.set_mute(Mute::Off);
            let current = voice.status().closings;
            assert_ne!(current, closings);
            assert!(!voice.verify_ring(closings, || panic!()));
            assert!(!voice.status().ready);
            assert!(voice.verify_ring(current, || true));
            assert!(voice.status().ready);
            voice.set_ring(false);
            voice.close();
            assert!(!voice.verify_ring(current, || panic!()));
            assert!(!voice.status().ready);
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

        #[test]
        fn a_confirmation_older_than_the_opening_is_never_trusted() {
            let (voice, _, mut client) = with_ring(timing());
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            wait_phase(&voice, "streaming");
            let since = voice.lock().ring.as_ref().unwrap().since;
            for age in [1, 100, 400] {
                let older = since - Duration::from_millis(age);
                let run = voice.status().run;
                assert_eq!(voice.confirm(run, older), Confirmation::Stale, "{age}");
                assert!(!voice.is_confirmed(), "{age}");
            }
            expect_silence(&mut client);
            let status = voice.status();
            assert_eq!((status.sent, status.ready, status.notice), (0, true, false));
            let run = voice.status().run;
            assert_eq!(voice.confirm(run, Instant::now()), Confirmation::Fresh);
            assert!(voice.is_confirmed());
            assert!(audio(&client.expect(AUDIO)).is_some());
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
            let status = voice.status();
            assert!(!status.ready && !status.notice);
            #[cfg(feature = "simulated-peripherals")]
            assert!(!status.wake());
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
        assert!(voice.observe(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(!voice.observe(|_| {}));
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

    fn expect_close(client: &mut NoiseClient) {
        if let Some((kind, _)) = client.receive() {
            panic!("message {kind} after the last one");
        }
    }

    fn check_closed(voice: &Voice, asked: Instant, limit: Duration) {
        assert!(voice.wait_closed());
        assert!(asked.elapsed() < limit, "{:?}", asked.elapsed());
        let status = voice.status();
        assert!(!status.subscribed);
        assert_eq!(status.phase, "idle");
        assert!(voice.lock().source.is_none());
    }

    const PROMPT: Duration = Duration::from_secs(1);

    struct Recorder(Vec<u32>);

    impl Outlet for Recorder {
        fn writable(&self) -> io::Result<bool> {
            Ok(true)
        }

        fn send(&mut self, kind: u32, _: &[u8]) -> io::Result<()> {
            self.0.push(kind);
            Ok(())
        }

        fn send_first(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
            self.send(kind, payload)
        }
    }

    mod wake_word_audio {
        use super::*;
        use std::collections::VecDeque;

        const WORD: WakeWord = WakeWord {
            id: "okay_nabu",
            phrase: "Okay Nabu",
            history: 24_000,
            light: false,
        };
        const BOTH: u64 = 1 | 8;
        const LIVE: u8 = 0xEE;

        struct Queue {
            waiting: VecDeque<[u8; FRAME_BYTES]>,
            live: u32,
            partial: bool,
        }

        impl AudioSource for Queue {
            fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
                match self.waiting.pop_front() {
                    Some(next) => *frame = next,
                    None if self.live == 0 => return Supply::End,
                    None => {
                        self.live -= 1;
                        frame.fill(LIVE);
                    }
                }
                Supply::Frame
            }

            fn capture(&self) -> Capture {
                Capture::Running
            }

            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            fn discard(&mut self) {
                self.waiting.clear();
            }

            fn queued(&self) -> u32 {
                (self.waiting.len() as u32).saturating_sub(self.partial.into())
            }
        }

        fn opening(history: u8, live: u32) -> Opening {
            opening_of(u32::from(history) * FRAME_BYTES as u32, live)
        }

        fn opening_of(bytes: u32, live: u32) -> Opening {
            let frames = bytes.div_ceil(FRAME_BYTES as u32) as u8;
            Opening {
                source: Box::new(Queue {
                    waiting: (0..frames).map(|n| [n; FRAME_BYTES]).collect(),
                    live,
                    partial: !bytes.is_multiple_of(FRAME_BYTES as u32),
                }),
                audio: WakeAudio {
                    bytes,
                    probability: 250,
                    cutoff: 247,
                },
            }
        }

        fn offering(timing: Timing, flags: u64) -> (Arc<Voice>, SocketAddr, NoiseClient) {
            let (voice, addr) = serve(timing);
            assert!(voice.offer_wake_word(WORD));
            assert!(!voice.offer_wake_word(WORD));
            let mut client = connect(addr);
            subscribe(&mut client, flags);
            voice.set_mute(Mute::Off);
            (voice, addr, client)
        }

        fn wake(voice: &Voice, history: u8, live: u32) {
            let attention = voice.attention().unwrap();
            voice
                .wake_with(attention.epoch, WORD.phrase, None, || {
                    Some(opening(history, live))
                })
                .unwrap();
        }

        fn configure(client: &mut NoiseClient, words: &[&str]) {
            let request = words
                .iter()
                .fold(Message::default(), |m, word| m.string(1, word));
            client.send(SET_CONFIGURATION as u16, &request.into_bytes());
            sync(client);
        }

        fn active(client: &mut NoiseClient) -> Vec<Vec<u8>> {
            client.send(CONFIGURATION_REQUEST as u16, &[]);
            let response = client.expect(CONFIGURATION_RESPONSE);
            Fields::new(&response)
                .filter_map(|field| match field.unwrap() {
                    (2, Value::Bytes(id)) => Some(id.to_vec()),
                    _ => None,
                })
                .collect()
        }

        fn error(client: &mut NoiseClient, code: &str) {
            let data = Message::default().string(1, "code").string(2, code);
            let event = Message::default()
                .uint(1, EVENT_ERROR)
                .bytes(2, &data.into_bytes());
            client.send(EVENT_RESPONSE as u16, &event.into_bytes());
        }

        fn ask_again(client: &mut NoiseClient, flags: u64) {
            let request = Message::default().bool(1, true).uint(2, flags);
            client.send(SUBSCRIBE_REQUEST as u16, &request.into_bytes());
        }

        fn wake_request(history: u8) -> Vec<u8> {
            let mut request = run_request(Some("Okay Nabu"));
            request.extend([0x32, 9]);
            request.extend(b"okay_nabu");
            request.extend([0x38, 0x80]);
            let eighths = u16::from(history) * 8;
            if eighths > 127 {
                request.push(0x80 | (eighths & 127) as u8);
                request.push((eighths >> 7) as u8);
            } else {
                request.push(eighths as u8);
            }
            request.push(0x45);
            request.extend((250.0f32 / 255.0).to_le_bytes());
            request.push(0x4D);
            request.extend((247.0f32 / 255.0).to_le_bytes());
            request
        }

        fn answered(client: &mut NoiseClient, history: u8) {
            assert_eq!(client.expect(RUN_REQUEST), wake_request(history));
            client.send(RUN_RESPONSE as u16, &[]);
        }

        #[test]
        fn the_request_carries_the_word_and_the_length_of_the_audio_before_it() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            assert!(voice.attention().unwrap().audio);
            wake(&voice, 3, 2);
            answered(&mut client, 3);
            for n in 0..3 {
                assert_eq!(audio(&client.expect(AUDIO)).unwrap(), [n; FRAME_BYTES]);
            }
            for _ in 0..2 {
                assert_eq!(audio(&client.expect(AUDIO)).unwrap(), [LIVE; FRAME_BYTES]);
            }
            assert_eq!(client.expect(AUDIO), [0x10, 1]);
            event(&mut client, EVENT_WAKE_WORD_END);
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
        }

        #[test]
        fn a_client_that_does_not_ask_gets_the_run_it_always_got() {
            let (voice, _, mut client) = offering(timing(), 4);
            let attention = voice.attention().unwrap();
            assert!(!attention.audio);
            voice
                .wake_with(attention.epoch, WORD.phrase, None, || Some(opening(9, 0)))
                .unwrap();
            assert_eq!(client.expect(RUN_REQUEST), run_request(Some("Okay Nabu")));
            client.send(RUN_RESPONSE as u16, &[]);
            assert_eq!(audio(&client.expect(AUDIO)).unwrap(), expected(1)[0]);
            assert!(voice.lock().verdict.is_none());
            assert_eq!(voice.lock().lead, 0);
        }

        #[test]
        fn without_the_option_nothing_is_offered_and_nothing_changes() {
            let (voice, _, mut client) = ready(timing());
            assert_eq!(voice.features() & FEATURE_WAKE_WORD_AUDIO, 0);
            assert_eq!(voice.wake_history(), 0);
            subscribe(&mut client, BOTH);
            assert!(!voice.attention().unwrap().audio);
            client.send(CONFIGURATION_REQUEST as u16, &[]);
            assert!(client.expect(CONFIGURATION_RESPONSE).is_empty());
            configure(&mut client, &[]);
            assert!(voice.attention().is_some());
            full_run(&voice, &mut client, 2);
        }

        #[test]
        fn an_offered_word_is_advertised_and_described() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            assert_eq!(voice.wake_history(), 24_000);
            client.send(DEVICE_INFO, &[]);
            let info = client.expect(10);
            let flags = Fields::new(&info).find_map(|field| match field.unwrap() {
                (17, Value::Varint(flags)) => Some(flags),
                _ => None,
            });
            assert_eq!(flags, Some(5 | 128));
            client.send(CONFIGURATION_REQUEST as u16, &[]);
            let mut wanted = vec![0x0A, 26, 0x0A, 9];
            wanted.extend(b"okay_nabu");
            wanted.extend([0x12, 9]);
            wanted.extend(b"Okay Nabu");
            wanted.extend([0x1A, 2]);
            wanted.extend(b"en");
            wanted.extend([0x12, 9]);
            wanted.extend(b"okay_nabu");
            wanted.extend([0x18, 1]);
            assert_eq!(client.expect(CONFIGURATION_RESPONSE), wanted);
        }

        #[test]
        fn the_button_sends_no_earlier_audio() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            full_run(&voice, &mut client, 2);
            assert!(voice.lock().audio.is_none());
            wake(&voice, 3, 0);
            answered(&mut client, 3);
            for n in 0..3 {
                assert_eq!(audio(&client.expect(AUDIO)).unwrap(), [n; FRAME_BYTES]);
            }
            assert_eq!(client.expect(AUDIO), [0x10, 1]);
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            full_run(&voice, &mut client, 2);
            assert!(voice.lock().audio.is_none());
            assert_eq!(voice.lock().lead, 0);
        }

        #[test]
        fn an_opening_that_fails_starts_a_plain_run() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            let attention = voice.attention().unwrap();
            voice
                .wake_with(attention.epoch, WORD.phrase, None, || None)
                .unwrap();
            assert_eq!(client.expect(RUN_REQUEST), run_request(Some("Okay Nabu")));
        }

        #[test]
        fn an_unsure_decision_starts_a_run_only_with_its_audio() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            let attention = voice.attention().unwrap();
            assert!(attention.audio && attention.paired.is_some());
            let refused = voice.wake_with(attention.epoch, WORD.phrase, attention.paired, || None);
            assert_eq!(refused, Err(Refused::Unsure));
            assert_eq!(voice.attention(), Some(attention));
            expect_silence(&mut client);
            voice
                .wake_with(attention.epoch, WORD.phrase, attention.paired, || {
                    Some(opening(3, 0))
                })
                .unwrap();
            assert_eq!(client.expect(RUN_REQUEST), wake_request(3));

            let (voice, _, mut client) = offering(timing(), 1);
            let attention = voice.attention().unwrap();
            assert!(!attention.audio && attention.paired.is_none());
            let refused =
                voice.wake_with(attention.epoch, WORD.phrase, Some(0), || panic!("opened"));
            assert_eq!(refused, Err(Refused::Unsure));
            expect_silence(&mut client);
        }

        #[test]
        fn an_unsure_decision_does_not_silence_a_timer() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            let (timers, _) = timed(&voice);
            timer_event(&mut client, 3, "a", 0);
            let attention = voice.attention().unwrap();
            assert!(attention.audio && attention.paired.is_none());
            let refused =
                voice.wake_with(attention.epoch, WORD.phrase, Some(0), || panic!("opened"));
            assert_eq!(refused, Err(Refused::Unsure));
            assert!(timers.describe().contains("1 ringing"));
            let sure = voice.wake_with(attention.epoch, WORD.phrase, None, || panic!("opened"));
            assert_eq!(sure, Err(Refused::Dismissed));
            assert!(timers.describe().contains("0 ringing"));
            assert!(voice.attention().unwrap().paired.is_some());
            expect_silence(&mut client);
        }

        #[test]
        fn a_word_that_cannot_silence_a_timer_yet_still_brings_its_audio() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            let (timers, _) = timed(&voice);
            timers.gate(false);
            timer_event(&mut client, 3, "a", 0);
            assert!(voice.calm().is_none());
            wake(&voice, 3, 0);
            assert_eq!(client.expect(RUN_REQUEST), wake_request(3));
        }

        #[test]
        fn a_stale_decision_opens_nothing() {
            let (voice, _, _client) = offering(timing(), BOTH);
            let attention = voice.attention().unwrap();
            voice.set_mute(Mute::On);
            voice.set_mute(Mute::Off);
            let refused = voice.wake_with(attention.epoch, WORD.phrase, None, || panic!("opened"));
            assert_eq!(refused, Err(Refused::Outdated));
        }

        #[test]
        fn a_repeated_subscription_changes_the_flag_only_and_ends_what_was_heard() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            let first = voice.attention().unwrap();
            subscribe(&mut client, BOTH);
            assert_eq!(voice.attention(), Some(first));
            subscribe(&mut client, 1);
            let second = voice.attention().unwrap();
            assert!(!second.audio);
            assert_ne!(second.epoch, first.epoch);
            subscribe(&mut client, BOTH);
            let third = voice.attention().unwrap();
            assert!(third.audio);
            assert_ne!(third.epoch, second.epoch);
            assert!(voice.status().subscribed);
            expect_silence(&mut client);
        }

        #[test]
        fn withdrawing_the_request_ends_a_run_that_still_holds_the_word() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            wake(&voice, 3, 20);
            assert_eq!(client.expect(RUN_REQUEST), wake_request(3));
            ask_again(&mut client, 1);
            assert!(client.expect(RUN_REQUEST).is_empty());
            client.send(RUN_RESPONSE as u16, &[]);
            assert!(client.expect(RUN_REQUEST).is_empty());
            expect_silence(&mut client);
            assert_eq!(voice.status().sent, 0);
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");

            subscribe(&mut client, BOTH);
            wake(&voice, 1, 20);
            answered(&mut client, 1);
            for _ in 0..3 {
                client.expect(AUDIO);
            }
            ask_again(&mut client, BOTH);
            ask_again(&mut client, 1);
            for _ in 3..21 {
                if client.receive().unwrap().0 != AUDIO {
                    panic!("the run ended");
                }
            }
        }

        #[test]
        fn a_waiting_client_brings_its_own_request() {
            for flags in [1, BOTH] {
                let mut quick = timing();
                quick.claim = Duration::from_millis(100);
                let (voice, addr, first) = offering(quick, BOTH ^ flags ^ 1);
                let mut second = connect(addr);
                let request = Message::default().bool(1, true).uint(2, flags);
                second.send(SUBSCRIBE_REQUEST as u16, &request.into_bytes());
                drop(first);
                sync(&mut second);
                let deadline = Instant::now() + Duration::from_secs(5);
                while !voice.status().subscribed || voice.lock().waiting.is_some() {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(voice.attention().unwrap().audio, flags == BOTH);
            }
        }

        #[test]
        fn the_client_switches_the_word_off_and_on() {
            let (voice, addr, mut client) = offering(timing(), BOTH);
            let first = voice.attention().unwrap();
            configure(&mut client, &["okay_nabu"]);
            assert_eq!(voice.attention(), Some(first));
            for off in [&[][..], &["hey_jarvis"], &["Okay_Nabu", "okay_nab"]] {
                configure(&mut client, off);
                assert_eq!(voice.attention(), None);
                assert!(active(&mut client).is_empty());
                let refused = voice.wake_with(first.epoch, WORD.phrase, None, || panic!("opened"));
                assert_eq!(refused, Err(Refused::Outdated));
                configure(&mut client, &["hey_jarvis", "okay_nabu"]);
                assert_eq!(active(&mut client), [b"okay_nabu"]);
                assert_ne!(voice.attention().unwrap().epoch, first.epoch);
            }
            configure(&mut client, &[]);
            full_run(&voice, &mut client, 2);

            let mut stranger = connect(addr);
            configure(&mut stranger, &["okay_nabu"]);
            assert_eq!(voice.attention(), None);
            drop(client);
            let mut next = connect(addr);
            subscribe(&mut next, BOTH);
            assert!(active(&mut next).is_empty());
        }

        #[test]
        fn a_broken_choice_closes_the_connection() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            client.send(SET_CONFIGURATION as u16, &[0x0A, 200, 1]);
            assert!(client.receive().is_none());
            assert!(voice.attention().is_none());
        }

        #[test]
        fn a_rejected_word_ends_the_run_quietly() {
            for early in [true, false] {
                let (voice, _, mut client) = offering(timing(), BOTH);
                wake(&voice, 3, MAX_FRAMES);
                assert_eq!(client.expect(RUN_REQUEST), wake_request(3));
                if early {
                    event(&mut client, EVENT_WAKE_WORD_REJECTED);
                    wait_phase(&voice, "awaiting the end");
                    client.send(RUN_RESPONSE as u16, &[]);
                } else {
                    client.send(RUN_RESPONSE as u16, &[]);
                    client.expect(AUDIO);
                    event(&mut client, EVENT_WAKE_WORD_REJECTED);
                    wait_phase(&voice, "awaiting the end");
                }
                assert!(voice.lock().source.is_none());
                let status = voice.status();
                assert!(!voice.lock().notice);
                #[cfg(any(
                    feature = "simulated-peripherals",
                    all(feature = "panel-ring", opendot_ul9)
                ))]
                assert_eq!(status.failures, 0);
                for _ in u32::from(!early)..status.sent {
                    client.expect(AUDIO);
                }
                event(&mut client, EVENT_RUN_END);
                wait_phase(&voice, "idle");
                expect_silence(&mut client);
                assert!(voice.attention().is_some());
                full_run(&voice, &mut client, 2);
            }
        }

        #[test]
        fn another_satellite_that_answers_is_no_failure() {
            for (code, phase) in [
                ("duplicate_wake_up_detected", "awaiting the end"),
                ("stt-stream-failed", "draining"),
                ("duplicate_wake_up_detected2", "draining"),
            ] {
                let (voice, _, mut client) = offering(timing(), BOTH);
                wake(&voice, 2, MAX_FRAMES);
                answered(&mut client, 2);
                client.expect(AUDIO);
                error(&mut client, code);
                wait_phase(&voice, phase);
                assert!(voice.lock().source.is_none());
                assert_eq!(voice.lock().notice, phase == "draining");
            }
            let (voice, _, mut client) = offering(timing(), BOTH);
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            client.expect(AUDIO);
            error(&mut client, "duplicate_wake_up_detected");
            wait_phase(&voice, "draining");
        }

        #[test]
        fn a_rejection_outside_a_checked_run_means_nothing() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            event(&mut client, EVENT_WAKE_WORD_REJECTED);
            sync(&mut client);
            assert_eq!(voice.status().phase, "idle");
            voice.start(20).unwrap();
            accept(&mut client);
            event(&mut client, EVENT_WAKE_WORD_REJECTED);
            for _ in 0..20 {
                assert!(audio(&client.expect(AUDIO)).is_some());
            }
            assert_eq!(client.expect(AUDIO), [0x10, 1]);
        }

        #[test]
        fn only_a_confirmed_word_keeps_the_microphone_open() {
            for verdict in [
                None,
                Some(EVENT_RUN_START),
                Some(EVENT_STT_START),
                Some(EVENT_WAKE_WORD_END),
            ] {
                let mut quick = timing();
                quick.verdict = Duration::from_millis(300);
                let (voice, _, mut client) = offering(quick, BOTH);
                wake(&voice, 2, MAX_FRAMES);
                answered(&mut client, 2);
                let asked = Instant::now();
                if let Some(kind) = verdict {
                    event(&mut client, kind);
                }
                thread::sleep(Duration::from_millis(200));
                assert_eq!(voice.status().phase, "streaming");
                let accepted = verdict == Some(EVENT_WAKE_WORD_END);
                thread::sleep(Duration::from_millis(500).saturating_sub(asked.elapsed()));
                assert_eq!(voice.status().phase == "streaming", accepted);
                assert_eq!(voice.lock().source.is_some(), accepted);
            }
        }

        fn held(voice: &Voice, flags: u64, bytes: u32) -> Link<'_> {
            voice.offer_wake_word(WORD);
            let link = attach(voice, flags);
            voice.set_mute(Mute::Off);
            let attention = voice.attention().unwrap();
            voice
                .wake_with(attention.epoch, WORD.phrase, None, || {
                    Some(opening_of(bytes, MAX_FRAMES))
                })
                .unwrap();
            link
        }

        fn at_once() -> Timing {
            Timing {
                frame: Duration::ZERO,
                ..timing()
            }
        }

        fn streamed(voice: &Voice, link: &Link<'_>, frames: u32) -> Sent {
            let mut sent = Sent::default();
            voice.step(link.id, &mut sent).unwrap();
            link.receive(RUN_RESPONSE, &[]).unwrap();
            for _ in 0..frames {
                voice.step(link.id, &mut sent).unwrap();
            }
            assert_eq!(voice.status().sent, frames);
            assert_eq!(voice.status().phase, "streaming");
            sent.0.clear();
            sent
        }

        fn told(link: &Link<'_>, kind: u64) {
            let event = Message::default().uint(1, kind).into_bytes();
            link.receive(EVENT_RESPONSE, &event).unwrap();
        }

        #[test]
        fn the_word_is_held_until_its_last_byte_is_sent() {
            type Revoke = fn(&Voice, &Link<'_>);
            let revokes: &[(&str, Revoke)] = &[
                ("no longer asked for", |_, link| ask(link, 1)),
                ("no audio over the connection", |_, link| ask(link, 8)),
                ("switched off", |_, link| {
                    assert!(link.receive(SET_CONFIGURATION, &[]).unwrap().is_none());
                }),
                #[cfg(all(feature = "satellite-ring", opendot_ul9))]
                ("no ring", |voice, _| voice.clear_ring()),
            ];
            let frame = FRAME_BYTES as u32;
            for (bytes, held_frames) in [
                (2 * frame, 2),
                (2 * frame + 2, 3),
                (3 * frame - 2, 3),
                (3 * frame, 3),
            ] {
                for sent_frames in 0..=4 {
                    for &(name, revoke) in revokes {
                        let voice = Voice::with_timing(at_once());
                        let link = held(&voice, BOTH, bytes);
                        let mut sent = streamed(&voice, &link, sent_frames);
                        revoke(&voice, &link);
                        voice.step(link.id, &mut sent).unwrap();
                        let ended = sent_frames < held_frames;
                        let what = format!("{name} {bytes} {sent_frames}");
                        assert_eq!(voice.status().phase == "streaming", !ended, "{what}");
                        assert_eq!(voice.lock().source.is_some(), !ended, "{what}");
                        let audio = sent.0.iter().filter(|(kind, _)| *kind == AUDIO).count();
                        assert_eq!(audio, usize::from(!ended), "{what}");
                    }
                }
            }
        }

        #[test]
        fn a_waiting_client_can_take_its_request_back() {
            let voice = Voice::with_timing(timing());
            voice.offer_wake_word(WORD);
            let first = attach(&voice, 1);
            let second = attach(&voice, BOTH);
            ask(&second, 8);
            voice.set_mute(Mute::Off);
            drop(first);
            assert!(voice.lock().owned_by(second.id));
            assert!(!voice.attention().unwrap().audio);
        }

        #[cfg(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        ))]
        #[test]
        fn a_device_with_a_ring_keeps_no_word_until_the_ring_works() {
            let voice = Voice::with_timing(timing());
            voice.offer_wake_word(WakeWord {
                light: true,
                ..WORD
            });
            let _link = attach(&voice, BOTH);
            voice.set_mute(Mute::Off);
            let bare = voice.attention().unwrap();
            assert!(!bare.audio);
            assert_eq!(voice.retain(bare.epoch, || panic!("kept")), None);
            voice.set_ring(false);
            assert_eq!(voice.attention(), None);
            voice.set_ring(true);
            let lit = voice.attention().unwrap();
            assert!(lit.audio);
            assert_eq!(voice.retain(lit.epoch, || 7), Some(7));
            voice
                .wake_with(bare.epoch, WORD.phrase, None, || panic!("opened"))
                .unwrap_err();
            #[cfg(all(feature = "satellite-ring", opendot_ul9))]
            {
                voice.clear_ring();
                assert!(!voice.attention().unwrap().audio);
            }
        }

        #[test]
        fn a_verdict_after_its_time_opens_nothing_again() {
            for late in [EVENT_WAKE_WORD_END, EVENT_RUN_START, EVENT_STT_START] {
                let voice = Voice::with_timing(at_once());
                let link = held(&voice, BOTH, 4096);
                let mut sent = streamed(&voice, &link, 1);
                voice.lock().verdict = Some(Instant::now());
                told(&link, late);
                assert_eq!(voice.status().phase, "aborting");
                voice.step(link.id, &mut sent).unwrap();
                assert!(sent.0.iter().all(|(kind, _)| *kind != AUDIO));
                assert_eq!(sent.0[0], (RUN_REQUEST, Vec::new()));
            }
            let voice = Voice::with_timing(at_once());
            let link = held(&voice, BOTH, 4096);
            let mut sent = streamed(&voice, &link, 1);
            voice.lock().verdict = Some(Instant::now());
            voice.step(link.id, &mut sent).unwrap();
            assert!(sent.0.iter().all(|(kind, _)| *kind != AUDIO));
        }

        #[test]
        fn a_verdict_is_waited_for_and_an_early_one_counts() {
            let mut slow = timing();
            slow.frame = Duration::from_secs(5);
            slow.probe = Duration::from_secs(5);
            slow.verdict = Duration::from_millis(400);
            for early in [false, true] {
                let voice = Voice::with_timing(slow.clone());
                let link = held(&voice, BOTH, 1024);
                let mut sent = Sent::default();
                voice.step(link.id, &mut sent).unwrap();
                if early {
                    told(&link, EVENT_WAKE_WORD_END);
                }
                link.receive(RUN_RESPONSE, &[]).unwrap();
                assert_eq!(voice.lock().verdict.is_none(), early);
                for _ in 0..3 {
                    let wait = voice.step(link.id, &mut sent).unwrap();
                    let left = wait.until.unwrap().duration_since(Instant::now());
                    if voice.status().sent > 1 {
                        assert_eq!(left <= slow.verdict, !early, "{left:?}");
                    }
                }
            }
        }

        #[cfg(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        ))]
        #[test]
        fn a_ring_confirmed_after_the_verdict_does_not_ask_for_another() {
            for accepted in [false, true] {
                let voice = Voice::with_timing(at_once());
                voice.set_ring(true);
                let link = held(&voice, BOTH, 1024);
                let mut sent = Sent::default();
                voice.step(link.id, &mut sent).unwrap();
                link.receive(RUN_RESPONSE, &[]).unwrap();
                if accepted {
                    told(&link, EVENT_WAKE_WORD_END);
                }
                let first = voice.lock().verdict;
                assert_eq!(first.is_none(), accepted);
                let run = voice.status().run;
                assert_eq!(voice.confirm(run, Instant::now()), Confirmation::Fresh);
                assert_eq!(voice.lock().verdict.is_none(), accepted);
                assert!(accepted || voice.lock().verdict >= first);
            }
        }

        #[test]
        fn unsubscribing_returns_the_stop_for_the_accepted_run() {
            let stop = Some((RUN_REQUEST, Vec::new()));
            let let_go = |voice: &Voice, link: &Link<'_>| {
                assert_eq!(link.receive(SUBSCRIBE_REQUEST, &[]).unwrap(), None);
                *voice.lock().held.as_mut().unwrap() = Instant::now();
                let mut sent = Sent::default();
                voice.step(link.id, &mut sent).unwrap();
                sent.0.pop().filter(|_| sent.0.is_empty())
            };
            for sent_frames in [0, 1, 5] {
                for ending in [false, true] {
                    let voice = Voice::with_timing(at_once());
                    let link = held(&voice, BOTH, 2048);
                    streamed(&voice, &link, sent_frames);
                    if ending {
                        told(&link, EVENT_WAKE_WORD_REJECTED);
                        assert_eq!(voice.status().phase, "awaiting the end");
                    }
                    assert_eq!(let_go(&voice, &link), stop);
                    assert!(voice.lock().source.is_none());
                    assert_eq!(link.receive(SUBSCRIBE_REQUEST, &[]).unwrap(), None);
                    ask(&link, BOTH);
                    assert!(voice.status().reconnecting);
                    assert_eq!(voice.attention(), None);
                    assert_eq!(voice.start(1), Err(Refused::Reconnecting));
                    told(&link, EVENT_RUN_END);
                    assert!(voice.attention().is_some());
                    voice.start(1).unwrap();
                }
            }
            let voice = Voice::with_timing(at_once());
            let link = held(&voice, BOTH, 2048);
            streamed(&voice, &link, 1);
            voice.stop();
            assert_eq!(voice.status().phase, "aborting");
            assert_eq!(link.receive(SUBSCRIBE_REQUEST, &[]).unwrap(), stop);
            let voice = Voice::with_timing(at_once());
            let link = held(&voice, BOTH, 2048);
            voice.step(link.id, &mut Sent::default()).unwrap();
            assert!(link.receive(SUBSCRIBE_REQUEST, &[]).is_err());
        }

        #[derive(Clone, Copy, Debug)]
        enum Left {
            Streaming(u32),
            Aborting,
            Draining,
            Rejected,
        }

        const LEFT: [Left; 5] = [
            Left::Streaming(0),
            Left::Streaming(2),
            Left::Aborting,
            Left::Draining,
            Left::Rejected,
        ];

        fn unsubscribed(voice: &Voice, left: Left, started: bool) -> Link<'_> {
            let link = held(voice, BOTH, 4096);
            let frames = if let Left::Streaming(frames) = left {
                frames
            } else {
                0
            };
            let mut sent = streamed(voice, &link, frames);
            if started {
                told(&link, EVENT_RUN_START);
            }
            match left {
                Left::Streaming(_) => {}
                Left::Aborting => voice.stop(),
                Left::Draining => {
                    voice.stop();
                    voice.step(link.id, &mut sent).unwrap();
                    assert_eq!(voice.status().phase, "draining");
                }
                Left::Rejected => told(&link, EVENT_WAKE_WORD_REJECTED),
            }
            link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
            if let Some(until) = &mut voice.lock().held {
                *until = Instant::now();
            }
            voice.step(link.id, &mut sent).unwrap();
            link
        }

        #[test]
        fn the_same_connection_starts_nothing_before_its_old_pipeline_ends() {
            for left in LEFT {
                for started in [false, true] {
                    for toggles in [1, 2] {
                        let what = format!("{left:?} {started} {toggles}");
                        let voice = Voice::with_timing(at_once());
                        let link = unsubscribed(&voice, left, started);
                        for _ in 1..toggles {
                            ask(&link, BOTH);
                            assert_eq!(link.receive(SUBSCRIBE_REQUEST, &[]).unwrap(), None);
                        }
                        ask(&link, BOTH);
                        voice.lock().losses.clear();
                        for late in [EVENT_WAKE_WORD_END, EVENT_RUN_START, EVENT_ERROR] {
                            told(&link, late);
                            assert_eq!(voice.attention(), None, "{what}");
                            assert_eq!(voice.start(1), Err(Refused::Reconnecting), "{what}");
                            assert!(voice.status().reconnecting, "{what}");
                        }
                        assert!(!voice.lock().accepted, "{what}");
                        told(&link, EVENT_RUN_END);
                        voice.start(4).unwrap();
                        let mut sent = streamed(&voice, &link, 1);
                        assert!(!voice.lock().accepted, "{what}");
                        voice.step(link.id, &mut sent).unwrap();
                        assert_eq!(voice.status().phase, "streaming", "{what}");
                        told(&link, EVENT_RUN_END);
                        assert_eq!(voice.status().phase, "idle", "{what}");
                    }
                }
            }
        }

        #[test]
        fn an_old_pipeline_that_ends_while_nobody_is_subscribed_is_over() {
            for left in LEFT {
                let voice = Voice::with_timing(at_once());
                let link = unsubscribed(&voice, left, false);
                told(&link, EVENT_RUN_START);
                let wait = voice.step(link.id, &mut Sent::default()).unwrap();
                assert_eq!(wait.until, None, "{left:?}");
                told(&link, EVENT_RUN_END);
                ask(&link, BOTH);
                assert!(voice.attention().is_some(), "{left:?}");
                voice.start(1).unwrap();
            }
        }

        #[test]
        fn an_old_pipeline_without_an_end_closes_the_connection() {
            for left in LEFT {
                for (started, later) in [(false, false), (true, false), (false, true)] {
                    let mut short = at_once();
                    short.drain = Duration::from_millis(200);
                    short.retire = Duration::from_millis(500);
                    let voice = Voice::with_timing(short.clone());
                    let link = unsubscribed(&voice, left, started);
                    let mut sent = Sent::default();
                    let wait = voice.step(link.id, &mut sent).unwrap();
                    assert_eq!(wait.until, None);
                    let asked = Instant::now();
                    ask(&link, BOTH);
                    if later {
                        told(&link, EVENT_RUN_START);
                        let first = voice.lock().owed[0].until;
                        thread::sleep(Duration::from_millis(2));
                        told(&link, EVENT_RUN_START);
                        assert_eq!(voice.lock().owed[0].until, first);
                    }
                    let limit = if started || later {
                        short.retire
                    } else {
                        short.drain
                    };
                    let what = format!("{left:?} {started} {later}");
                    let until = voice.step(link.id, &mut sent).unwrap().until.unwrap();
                    assert!(until >= asked + limit, "{what}");
                    assert!(until <= Instant::now() + limit, "{what}");
                    thread::sleep(until.saturating_duration_since(Instant::now()));
                    let error = voice.step(link.id, &mut sent).unwrap_err();
                    assert_eq!(error.kind(), ErrorKind::TimedOut, "{what}");
                    assert_eq!(sent.0, [], "{what}");
                }
            }
        }

        fn pass(voice: &Voice) {
            let until = voice.lock().losses.last().unwrap().until;
            thread::sleep(until.saturating_duration_since(Instant::now()));
        }

        #[cfg(feature = "announce")]
        #[derive(Default)]
        struct Sudden {
            starts: std::sync::atomic::AtomicBool,
            generation: std::sync::atomic::AtomicU64,
        }

        #[cfg(feature = "announce")]
        impl Speaker for Sudden {
            fn speak(
                &self,
                _: &[&str],
                _: Order,
                _: crate::speech::Completion,
            ) -> Result<u64, String> {
                Err("unused".into())
            }

            fn hush(&self, _: u64) {}

            fn interrupt(&self) {}

            fn generation(&self) -> u64 {
                self.generation.load(std::sync::atomic::Ordering::SeqCst)
            }

            fn playing(&self) -> bool {
                false
            }

            fn quiet(&self) -> bool {
                let order = std::sync::atomic::Ordering::SeqCst;
                if self.starts.swap(false, order) {
                    self.generation.fetch_add(1, order);
                }
                true
            }
        }

        #[cfg(feature = "announce")]
        #[test]
        fn playback_that_starts_during_the_check_outdates_what_was_heard() {
            let order = std::sync::atomic::Ordering::SeqCst;
            let voice = Voice::with_timing(timing());
            voice.offer_wake_word(WORD);
            let speaker = Arc::new(Sudden::default());
            assert!(voice.set_speaker(Arc::clone(&speaker) as Arc<dyn Speaker>));
            let _link = attach(&voice, BOTH);
            voice.set_mute(Mute::Off);
            speaker.starts.store(true, order);
            let before = voice.attention().unwrap().epoch;
            assert_eq!(speaker.generation.load(order), 1);
            assert_eq!(voice.retain(before, || ()), None);
            let refused = voice.wake_with(before, WORD.phrase, None, || panic!("opened"));
            assert_eq!(refused, Err(Refused::Outdated));
            let after = voice.attention().unwrap().epoch;
            assert_ne!(after, before);
            assert_eq!(voice.retain(after, || ()), Some(()));
            speaker.starts.store(true, order);
            let refused = voice.wake_with(after, WORD.phrase, None, || panic!("opened"));
            assert_eq!(refused, Err(Refused::Outdated));
            assert_eq!(speaker.generation.load(order), 2);
        }

        #[test]
        fn a_client_that_wants_to_subscribe_ends_a_run_that_still_holds_the_word() {
            let bytes = 2 * FRAME_BYTES as u32 + 100;
            for frames in [None, Some(0), Some(1), Some(2)] {
                for leaves in [false, true] {
                    for answered in [false, true] {
                        let what = format!("{frames:?} {leaves} {answered}");
                        let voice = Voice::with_timing(at_once());
                        let link = held(&voice, BOTH, bytes);
                        let mut sent = Sent::default();
                        if answered {
                            sent = streamed(&voice, &link, frames.unwrap_or(0));
                            assert_eq!(voice.status().phase, "streaming");
                        } else if frames.is_some() {
                            voice.step(link.id, &mut sent).unwrap();
                            assert_eq!(voice.status().phase, "requested");
                        }
                        sent.0.clear();
                        let other = attach(&voice, BOTH);
                        assert!(voice.lock().source.is_none(), "{what}");
                        if leaves {
                            drop(other);
                        }
                        for _ in 0..4 {
                            voice.step(link.id, &mut sent).unwrap();
                        }
                        assert!(sent.0.iter().all(|(kind, _)| *kind != AUDIO), "{what}");
                        let started = answered || frames.is_some();
                        let asked = |(kind, body): &(u32, Vec<u8>)| {
                            *kind == RUN_REQUEST && !body.is_empty()
                        };
                        assert!(!sent.0.iter().any(asked), "{what}");
                        assert_eq!(voice.status().phase != "idle", started, "{what}");
                    }
                }
            }
        }

        #[test]
        fn a_client_that_wants_to_subscribe_leaves_a_run_without_the_word_alone() {
            for word in [false, true] {
                let voice = Voice::with_timing(at_once());
                let link = if word {
                    held(&voice, BOTH, FRAME_BYTES as u32)
                } else {
                    let link = attach(&voice, BOTH);
                    voice.set_mute(Mute::Off);
                    voice.start(MAX_FRAMES).unwrap();
                    link
                };
                let mut sent = streamed(&voice, &link, u32::from(word));
                let other = attach(&voice, BOTH);
                voice.step(link.id, &mut sent).unwrap();
                assert_eq!(voice.status().phase, "streaming", "{word}");
                assert_eq!(voice.status().sent, 1 + u32::from(word));
                drop(other);
            }
        }

        fn brief() -> Timing {
            Timing {
                drain: Duration::from_millis(150),
                retire: Duration::from_millis(600),
                ..at_once()
            }
        }

        #[test]
        fn a_lost_connection_that_owes_an_end_holds_the_next_one() {
            for timed_out in [false, true] {
                let voice = Voice::with_timing(brief());
                let old = unsubscribed(&voice, Left::Streaming(1), true);
                ask(&old, BOTH);
                pass(&voice);
                assert!(voice.status().reconnecting);
                if timed_out {
                    thread::sleep(voice.timing.retire);
                    voice.step(old.id, &mut Sent::default()).unwrap_err();
                }
                let gone = Instant::now();
                drop(old);
                let next = attach(&voice, BOTH);
                assert_eq!(voice.attention(), None);
                assert_eq!(voice.start(1), Err(Refused::Reconnecting));
                let until = voice.lock().losses.last().unwrap().until;
                assert!(until >= gone + voice.timing.drain);
                told(&next, EVENT_RUN_END);
                assert!(voice.attention().is_some());
                drop(next);
                let _last = attach(&voice, BOTH);
                assert!(voice.attention().is_some());
            }
        }

        #[test]
        fn an_end_releases_only_the_wait_for_its_own_connection() {
            let voice = Voice::with_timing(brief());
            let first = unsubscribed(&voice, Left::Streaming(1), true);
            let second = attach(&voice, BOTH);
            assert_eq!(voice.start(1), Err(Refused::Reconnecting));
            pass(&voice);
            voice.start(MAX_FRAMES).unwrap();
            streamed(&voice, &second, 1);
            ask(&first, BOTH);
            drop(second);
            told(&first, EVENT_RUN_END);
            assert_eq!(voice.start(1), Err(Refused::Reconnecting));
            pass(&voice);
            voice.start(1).unwrap();

            let voice = Voice::with_timing(at_once());
            let old = unsubscribed(&voice, Left::Streaming(1), true);
            told(&old, EVENT_RUN_END);
            let _next = attach(&voice, BOTH);
            assert!(voice.attention().is_some());
        }

        #[test]
        fn the_wait_for_an_old_end_runs_only_while_subscribed() {
            type Leave = fn(&Voice, &Link<'_>);
            let leave: [Leave; 2] = [
                |voice, _| {
                    let owner = voice.lock().owner.as_ref().unwrap().id;
                    let mut sent = Sent::default();
                    voice.step(owner, &mut sent).unwrap();
                    voice.pong(owner).unwrap();
                    assert!(voice.lock().waiting.is_none());
                },
                |_, link| {
                    link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                },
            ];
            for leave in leave {
                let voice = Voice::with_timing(brief());
                let old = unsubscribed(&voice, Left::Streaming(1), false);
                let other = attach(&voice, BOTH);
                ask(&old, BOTH);
                leave(&voice, &old);
                drop(other);
                thread::sleep(2 * voice.timing.drain);
                ask(&old, BOTH);
                let wait = voice.step(old.id, &mut Sent::default()).unwrap();
                assert!(wait.until.unwrap() > Instant::now());
            }

            let voice = Voice::with_timing(brief());
            let link = unsubscribed(&voice, Left::Streaming(1), false);
            ask(&link, BOTH);
            let first = voice.lock().owed[0].until;
            ask(&link, 1);
            ask(&link, BOTH);
            assert_eq!(voice.lock().owed[0].until, first);
            link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
            assert_eq!(voice.lock().owed[0].until, None);
            thread::sleep(2 * voice.timing.drain);
            told(&link, EVENT_RUN_START);
            assert_eq!(voice.lock().owed[0].until, None);
            ask(&link, BOTH);
            voice.step(link.id, &mut Sent::default()).unwrap();
            assert!(voice.lock().owed[0].until > first);
        }

        #[test]
        fn a_lost_connection_outdates_what_the_next_one_heard() {
            for ended in [false, true] {
                let voice = Voice::with_timing(brief());
                let old = unsubscribed(&voice, Left::Streaming(1), true);
                let next = attach(&voice, BOTH);
                pass(&voice);
                let wiped = Arc::new(AtomicUsize::new(0));
                let count = Arc::clone(&wiped);
                voice.on_forget(move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                });
                let heard = voice.attention().unwrap().epoch;
                assert_eq!(voice.retain(heard, || 5), Some(5));
                drop(old);
                assert_eq!(wiped.load(std::sync::atomic::Ordering::SeqCst), 1);
                assert_eq!(voice.attention(), None);
                let during = voice.lock().epoch;
                assert_eq!(voice.retain(during, || panic!("kept")), None);
                let refused = voice.wake_with(during, WORD.phrase, None, || panic!("opened"));
                assert!(refused.is_err());
                if ended {
                    told(&next, EVENT_RUN_END);
                } else {
                    pass(&voice);
                }
                let after = voice.attention().unwrap().epoch;
                assert_ne!(after, heard);
                assert_eq!(voice.retain(heard, || panic!("kept")), None);
                let refused = voice.wake_with(heard, WORD.phrase, None, || panic!("opened"));
                assert_eq!(refused, Err(Refused::Outdated));
                assert_eq!(voice.retain(after, || 5), Some(5));
            }
        }

        #[test]
        fn a_lost_connection_ends_a_run_that_still_holds_the_word() {
            let frame = FRAME_BYTES as u32;
            let phases = [
                None,
                Some(None),
                Some(Some(0)),
                Some(Some(1)),
                Some(Some(2)),
            ];
            for bytes in [2 * frame, 2 * frame + 2] {
                for phase in phases {
                    for ended in [false, true] {
                        let what = format!("{bytes} {phase:?} {ended}");
                        let voice = Voice::with_timing(at_once());
                        let old = unsubscribed(&voice, Left::Streaming(1), true);
                        let next = attach(&voice, BOTH);
                        voice.lock().losses.clear();
                        let epoch = voice.attention().unwrap().epoch;
                        let open = || Some(opening_of(bytes, MAX_FRAMES));
                        voice.wake_with(epoch, WORD.phrase, None, open).unwrap();
                        let mut sent = Sent::default();
                        match phase {
                            None => {}
                            Some(None) => {
                                voice.step(next.id, &mut sent).unwrap();
                                assert_eq!(voice.status().phase, "requested");
                            }
                            Some(Some(frames)) => sent = streamed(&voice, &next, frames),
                        }
                        sent.0.clear();
                        let mut unread = [0; 64];
                        while (&next.wake).read(&mut unread).is_ok() {}
                        let gone = phase == Some(Some(2)) && bytes == 2 * frame;
                        drop(old);
                        assert_eq!((&next.wake).read(&mut unread).unwrap(), 1, "{what}");
                        assert!(voice.status().reconnecting, "{what}");
                        assert_eq!(voice.lock().source.is_some(), gone, "{what}");
                        if ended && !gone {
                            told(&next, EVENT_RUN_END);
                        }
                        for _ in 0..4 {
                            voice.step(next.id, &mut sent).unwrap();
                        }
                        let audio = sent.0.iter().any(|(kind, _)| *kind == AUDIO);
                        assert_eq!(audio, gone, "{what}");
                        let asks = |(kind, body): &(u32, Vec<u8>)| {
                            *kind == RUN_REQUEST && !body.is_empty()
                        };
                        assert!(!sent.0.iter().any(asks), "{what}");
                        if gone {
                            assert_eq!(voice.status().phase, "streaming", "{what}");
                        }
                        let idle = ended && phase.is_none();
                        assert_eq!(voice.attention().is_some(), idle, "{what}");
                    }
                }
            }
        }

        #[test]
        fn a_lost_connection_leaves_a_run_without_the_word_alone() {
            for owed in [false, true] {
                let voice = Voice::with_timing(at_once());
                let old = unsubscribed(&voice, Left::Streaming(1), true);
                if !owed {
                    told(&old, EVENT_RUN_END);
                }
                let next = attach(&voice, BOTH);
                if owed {
                    voice.lock().losses.clear();
                    voice.start(MAX_FRAMES).unwrap();
                } else {
                    let epoch = voice.attention().unwrap().epoch;
                    let open = || Some(opening_of(4096, MAX_FRAMES));
                    voice.wake_with(epoch, WORD.phrase, None, open).unwrap();
                }
                let mut sent = streamed(&voice, &next, 1);
                drop(old);
                assert_eq!(voice.status().reconnecting, owed);
                voice.step(next.id, &mut sent).unwrap();
                assert_eq!(voice.status().phase, "streaming", "{owed}");
                assert_eq!(voice.status().sent, 2, "{owed}");
            }
        }

        #[test]
        fn an_accepted_run_that_sent_nothing_holds_the_next_connection() {
            for left in LEFT {
                for started in [false, true] {
                    let what = format!("{left:?} {started}");
                    let voice = Voice::with_timing(brief());
                    let old = held(&voice, BOTH, 4096);
                    let frames = if let Left::Streaming(frames) = left {
                        frames
                    } else {
                        0
                    };
                    let mut sent = streamed(&voice, &old, frames);
                    if started {
                        told(&old, EVENT_RUN_START);
                    }
                    match left {
                        Left::Streaming(_) => {}
                        Left::Aborting => voice.stop(),
                        Left::Draining => {
                            voice.stop();
                            voice.step(old.id, &mut sent).unwrap();
                            assert_eq!(voice.status().phase, "draining");
                        }
                        Left::Rejected => told(&old, EVENT_WAKE_WORD_REJECTED),
                    }
                    drop(old);
                    let next = attach(&voice, BOTH);
                    assert_eq!(voice.start(1), Err(Refused::Reconnecting), "{what}");
                    assert_eq!(voice.attention(), None, "{what}");
                    told(&next, EVENT_RUN_END);
                    voice.start(1).unwrap();
                }
            }
            let voice = Voice::with_timing(brief());
            let old = attach(&voice, BOTH);
            voice.set_mute(Mute::Off);
            voice.start(1).unwrap();
            voice.step(old.id, &mut Sent::default()).unwrap();
            assert_eq!(voice.status().phase, "requested");
            drop(old);
            let _next = attach(&voice, BOTH);
            voice.start(1).unwrap();
        }

        #[test]
        fn overlapping_losses_wait_apart() {
            for (both, within_hold) in [(false, false), (true, false), (false, true), (true, true)]
            {
                let voice = Voice::with_timing(brief());
                let first = unsubscribed(&voice, Left::Streaming(1), true);
                let second = attach(&voice, BOTH);
                pass(&voice);
                voice.start(MAX_FRAMES).unwrap();
                streamed(&voice, &second, 1);
                drop(first);
                second.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                if !within_hold {
                    *voice.lock().held.as_mut().unwrap() = Instant::now();
                    voice.step(second.id, &mut Sent::default()).unwrap();
                    assert_eq!(voice.lock().losses.len(), 2);
                }
                told(&second, EVENT_RUN_END);
                let third = attach(&voice, BOTH);
                voice.step(second.id, &mut Sent::default()).unwrap();
                assert!(voice.lock().owned_by(third.id));
                assert_eq!(voice.lock().losses.len(), 1);
                assert_eq!(voice.start(1), Err(Refused::Reconnecting));
                assert_eq!(voice.attention(), None);
                if both {
                    told(&third, EVENT_RUN_END);
                } else {
                    pass(&voice);
                }
                voice.start(1).unwrap();
            }

            let voice = Voice::with_timing(brief());
            let first = unsubscribed(&voice, Left::Streaming(1), true);
            let second = attach(&voice, BOTH);
            pass(&voice);
            voice.start(MAX_FRAMES).unwrap();
            streamed(&voice, &second, 1);
            drop(first);
            drop(second);
            let third = attach(&voice, BOTH);
            assert_eq!(voice.lock().losses.len(), 2);
            told(&third, EVENT_RUN_END);
            assert_eq!(voice.start(1), Err(Refused::Reconnecting));
            told(&third, EVENT_RUN_END);
            voice.start(1).unwrap();
        }

        #[cfg(feature = "announce")]
        #[derive(Default)]
        struct Scripted {
            checks: AtomicUsize,
            from: usize,
            begins: bool,
            interrupted: AtomicUsize,
            generation: std::sync::atomic::AtomicU64,
        }

        #[cfg(feature = "announce")]
        impl Speaker for Scripted {
            fn speak(
                &self,
                _: &[&str],
                _: Order,
                _: crate::speech::Completion,
            ) -> Result<u64, String> {
                Err("unused".into())
            }

            fn hush(&self, _: u64) {}

            fn interrupt(&self) {
                let order = std::sync::atomic::Ordering::SeqCst;
                self.interrupted.fetch_add(1, order);
            }

            fn generation(&self) -> u64 {
                self.generation.load(std::sync::atomic::Ordering::SeqCst)
            }

            fn playing(&self) -> bool {
                false
            }

            fn quiet(&self) -> bool {
                let order = std::sync::atomic::Ordering::SeqCst;
                let at = self.checks.fetch_add(1, order);
                if self.begins && at == self.from {
                    self.generation.fetch_add(1, order);
                }
                self.begins || at < self.from
            }
        }

        #[cfg(feature = "announce")]
        #[test]
        fn a_wake_word_never_waits_for_playback_to_end() {
            let order = std::sync::atomic::Ordering::SeqCst;
            let (mut started, mut refused) = (0, 0);
            for paired in [false, true] {
                for begins in [false, true] {
                    for from in 0..6 {
                        let what = format!("{paired} {begins} {from}");
                        let voice = Voice::with_timing(at_once());
                        voice.offer_wake_word(WORD);
                        let link = attach(&voice, BOTH);
                        voice.set_mute(Mute::Off);
                        let speaker = Arc::new(Scripted {
                            begins,
                            from,
                            ..Scripted::default()
                        });
                        assert!(voice.set_speaker(Arc::clone(&speaker) as Arc<dyn Speaker>));
                        let epoch = voice.listening_epoch(&voice.lock());
                        let calm = paired.then_some(0);
                        let result =
                            voice.wake_with(epoch, WORD.phrase, calm, || Some(opening(3, 0)));
                        let mut sent = Sent::default();
                        voice.step(link.id, &mut sent).unwrap();
                        let asked = sent.0.iter().find(|(kind, _)| *kind == RUN_REQUEST);
                        if result.is_ok() {
                            started += 1;
                            assert_eq!(voice.status().phase, "requested", "{what}");
                            assert_eq!(asked.unwrap().1, wake_request(3), "{what}");
                        } else {
                            refused += 1;
                            assert_eq!(result, Err(Refused::Outdated), "{what}");
                            assert_eq!(voice.status().phase, "idle", "{what}");
                            assert!(asked.is_none(), "{what}");
                            assert_eq!(voice.lock().run, 0, "{what}");
                            assert_eq!(speaker.interrupted.load(order), 0, "{what}");
                        }
                    }
                }
            }
            assert!(started >= 8 && refused >= 8, "{started} {refused}");
        }

        #[cfg(feature = "announce")]
        #[test]
        fn playback_that_starts_while_the_history_is_opened_refuses_the_word() {
            for begins in [false, true] {
                for paired in [None, Some(0)] {
                    let voice = Voice::with_timing(at_once());
                    voice.offer_wake_word(WORD);
                    let _link = attach(&voice, BOTH);
                    voice.set_mute(Mute::Off);
                    let speaker = Arc::new(Scripted {
                        begins,
                        from: 1_000,
                        ..Scripted::default()
                    });
                    assert!(voice.set_speaker(Arc::clone(&speaker) as Arc<dyn Speaker>));
                    let epoch = voice.attention().unwrap().epoch;
                    let refused = voice.wake_with(epoch, WORD.phrase, paired, || {
                        let order = std::sync::atomic::Ordering::SeqCst;
                        speaker.checks.store(1_000, order);
                        Some(opening(3, 0))
                    });
                    assert_eq!(refused, Err(Refused::Outdated));
                    assert_eq!(voice.status().phase, "idle");
                    assert_eq!(voice.lock().run, 0);
                    assert!(voice.lock().source.is_none());
                }
            }
        }

        #[test]
        fn a_timer_that_rings_while_the_history_is_opened_stops_an_unsure_word() {
            type Turn = fn(&crate::timers::Timers);
            fn ring(timers: &crate::timers::Timers) {
                let ended = crate::timers::tests::message(3, "a", "", 0, 0, false);
                timers.receive(crate::timers::decode(&ended).unwrap().unwrap());
            }
            let turns: [(&str, Turn, bool); 3] = [
                ("nothing", |_| {}, true),
                ("rings", ring, false),
                (
                    "rings and is dismissed",
                    |timers| {
                        ring(timers);
                        assert!(timers.dismiss(Dismissal::Console));
                    },
                    false,
                ),
            ];
            for (name, turn, starts) in turns {
                for sure in [false, true] {
                    let voice = Voice::with_timing(at_once());
                    voice.offer_wake_word(WORD);
                    let link = attach(&voice, BOTH);
                    voice.set_mute(Mute::Off);
                    let (timers, _) = timed(&voice);
                    let attention = voice.attention().unwrap();
                    let paired = attention.paired.filter(|_| !sure);
                    assert_eq!(paired.is_none(), sure);
                    let result = voice.wake_with(attention.epoch, WORD.phrase, paired, || {
                        turn(&timers);
                        Some(opening(3, 0))
                    });
                    let mut sent = Sent::default();
                    voice.step(link.id, &mut sent).unwrap();
                    if starts || sure {
                        assert_eq!(result, Ok(()), "{name}");
                        assert_eq!(sent.0[0], (RUN_REQUEST, wake_request(3)), "{name}");
                    } else {
                        assert_eq!(result, Err(Refused::Unsure), "{name}");
                        assert_eq!(voice.status().phase, "idle", "{name}");
                        assert_eq!(voice.lock().run, 0, "{name}");
                        assert!(sent.0.is_empty(), "{name}");
                        assert_eq!(timers.calm().is_none(), name == "rings");
                    }
                }
            }
        }

        #[test]
        fn a_client_that_moves_up_is_woken_to_wait_for_its_old_end() {
            let voice = Voice::with_timing(brief());
            let old = unsubscribed(&voice, Left::Streaming(1), true);
            let other = attach(&voice, BOTH);
            ask(&old, BOTH);
            let mut sent = Sent::default();
            assert_eq!(voice.step(old.id, &mut sent).unwrap().until, None);
            let mut bytes = [0; 64];
            while (&old.wake).read(&mut bytes).is_ok() {}
            drop(other);
            assert_eq!((&old.wake).read(&mut bytes).unwrap(), 1);
            let until = voice.step(old.id, &mut sent).unwrap().until.unwrap();
            assert!(until > Instant::now());
            thread::sleep(until.saturating_duration_since(Instant::now()));
            let error = voice.step(old.id, &mut sent).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::TimedOut);
        }

        fn finished(voice: &Voice, link: &Link<'_>) -> usize {
            let mut sent = Sent::default();
            for _ in 0..3 {
                voice.step(link.id, &mut sent).unwrap();
            }
            let reports = sent.0.iter().filter(|(kind, _)| *kind == RESPONSE_FINISHED);
            reports
                .inspect(|(_, body)| assert!(body.is_empty()))
                .count()
        }

        #[test]
        fn an_answer_cut_by_a_new_subscription_is_reported_once() {
            let answer = [
                EVENT_RUN_START,
                EVENT_TTS_START,
                EVENT_TTS_END,
                EVENT_RUN_END,
            ];
            for before in 0..=answer.len() {
                for toggles in [1, 2] {
                    let what = format!("{before} {toggles}");
                    let voice = Voice::with_timing(at_once());
                    let link = held(&voice, BOTH, 4096);
                    streamed(&voice, &link, 1);
                    for kind in &answer[..before] {
                        told(&link, *kind);
                    }
                    for _ in 0..toggles {
                        link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                        assert_eq!(finished(&voice, &link), 0, "{what}");
                        ask(&link, BOTH);
                    }
                    for kind in &answer[before..] {
                        assert_eq!(finished(&voice, &link), 0, "{what}");
                        told(&link, *kind);
                    }
                    voice.start(1).unwrap();
                    let mut sent = Sent::default();
                    for _ in 0..3 {
                        voice.step(link.id, &mut sent).unwrap();
                    }
                    let kinds: Vec<_> = sent.0.iter().map(|(kind, _)| *kind).collect();
                    assert_eq!(kinds, [RESPONSE_FINISHED, RUN_REQUEST], "{what}");
                    assert!(voice.lock().unreported.is_empty(), "{what}");
                }
            }
        }

        #[cfg(feature = "announce")]
        #[test]
        fn a_cut_announcement_and_a_late_answer_are_reported_once() {
            let voice = Voice::with_timing(at_once());
            let speaker: Arc<dyn Speaker> = Arc::new(Sudden::default());
            assert!(voice.set_speaker(speaker));
            let link = held(&voice, BOTH, 4096);
            streamed(&voice, &link, 1);
            link.receive(ANNOUNCE_REQUEST, &[]).unwrap();
            link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
            assert_eq!(voice.lock().unreported, [link.id]);
            assert!(!voice.lock().owed[0].spoke);
            told(&link, EVENT_TTS_START);
            assert!(voice.lock().owed[0].spoke);
            told(&link, EVENT_RUN_END);
            assert_eq!(finished(&voice, &link), 0);
            for reports in [1, 0, 0] {
                ask(&link, BOTH);
                assert_eq!(finished(&voice, &link), reports);
                link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
            }
        }

        #[test]
        fn a_cut_answer_is_reported_to_its_own_connection_only() {
            for ended in [false, true] {
                let voice = Voice::with_timing(brief());
                let old = held(&voice, BOTH, 4096);
                streamed(&voice, &old, 1);
                told(&old, EVENT_TTS_START);
                if ended {
                    told(&old, EVENT_RUN_END);
                }
                old.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                let other = attach(&voice, BOTH);
                assert_eq!(finished(&voice, &other), 0);
                if !ended {
                    told(&old, EVENT_RUN_END);
                }
                assert_eq!(finished(&voice, &other), 0);
                drop(other);
                ask(&old, BOTH);
                assert_eq!(finished(&voice, &old), 1);
                assert_eq!(finished(&voice, &old), 0);
            }
            let voice = Voice::with_timing(brief());
            let old = held(&voice, BOTH, 4096);
            streamed(&voice, &old, 1);
            told(&old, EVENT_TTS_START);
            old.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
            drop(old);
            assert!(voice.lock().unreported.is_empty());
            let next = attach(&voice, BOTH);
            told(&next, EVENT_RUN_END);
            assert_eq!(finished(&voice, &next), 0);
            let voice = Voice::with_timing(brief());
            let lost = held(&voice, BOTH, 4096);
            streamed(&voice, &lost, 1);
            told(&lost, EVENT_TTS_START);
            assert!(voice.lock().responding);
            drop(lost);
            assert!(voice.lock().unreported.is_empty());
        }

        #[test]
        fn a_client_that_is_found_ends_the_loss_that_ends_first() {
            let voice = Voice::with_timing(at_once());
            let mut inner = voice.lock();
            for (link, hours) in [(1, 2), (2, 4), (2, 1), (3, 3)] {
                inner.lose(link, Duration::from_secs(3_600 * hours));
            }
            for left in [vec![1, 3], vec![3], vec![]] {
                assert!(inner.find());
                let mut links: Vec<_> = inner.losses.iter().map(|lost| lost.link).collect();
                links.sort_unstable();
                assert_eq!(links, left);
            }
            assert!(!inner.find());
        }

        #[test]
        fn the_old_pipeline_of_one_connection_does_not_hold_another() {
            let voice = Voice::with_timing(at_once());
            let old = unsubscribed(&voice, Left::Streaming(1), true);
            let new = attach(&voice, BOTH);
            assert_eq!(voice.start(1), Err(Refused::Reconnecting));
            pass(&voice);
            voice.start(4).unwrap();
            streamed(&voice, &new, 1);
            told(&old, EVENT_RUN_END);
            assert_eq!(voice.status().phase, "streaming");
            drop(old);
            assert!(voice.lock().owed.is_empty());
            let voice = Voice::with_timing(at_once());
            let old = unsubscribed(&voice, Left::Streaming(1), true);
            assert_eq!(voice.lock().owed.len(), 1);
            drop(old);
            assert!(voice.lock().owed.is_empty());
            for frames in [0, 1] {
                let voice = Voice::with_timing(at_once());
                let lost = held(&voice, BOTH, 4096);
                streamed(&voice, &lost, frames);
                assert!(voice.lock().losses.is_empty());
                drop(lost);
                let inner = voice.lock();
                assert!(inner.owed.is_empty());
                assert!(!inner.losses.is_empty(), "{frames}");
            }
        }

        #[cfg(any(
            feature = "simulated-peripherals",
            feature = "simulated-voice-input",
            all(feature = "ul9-button", opendot_ul9)
        ))]
        #[test]
        fn a_press_is_not_lost_to_a_client_that_waits() {
            let voice = Voice::with_timing(at_once());
            let link = held(&voice, BOTH, 4096);
            streamed(&voice, &link, 1);
            let press = voice.action_press();
            let other = attach(&voice, 1);
            assert_eq!(voice.action_release(&press), Ok(()));
            assert_eq!(voice.status().phase, "aborting");
            drop(other);
        }

        struct Slow;

        impl AudioSource for Slow {
            fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
                thread::sleep(Duration::from_millis(80));
                frame.fill(7);
                Supply::Frame
            }

            fn capture(&self) -> Capture {
                Capture::Running
            }

            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            fn discard(&mut self) {}
        }

        #[test]
        fn a_verdict_due_during_a_read_discards_the_frame() {
            for accepted in [false, true] {
                let mut short = at_once();
                short.verdict = Duration::from_millis(40);
                let voice = Voice::with_timing(short);
                voice.offer_wake_word(WORD);
                let link = attach(&voice, BOTH);
                voice.set_mute(Mute::Off);
                let attention = voice.attention().unwrap();
                voice
                    .wake_with(attention.epoch, WORD.phrase, None, || {
                        Some(Opening {
                            source: Box::new(Slow),
                            ..opening(3, 0)
                        })
                    })
                    .unwrap();
                let mut sent = streamed(&voice, &link, 0);
                if accepted {
                    told(&link, EVENT_WAKE_WORD_END);
                }
                assert!(accepted || voice.lock().verdict.unwrap() > Instant::now());
                voice.step(link.id, &mut sent).unwrap();
                let audio = sent.0.iter().filter(|(kind, _)| *kind == AUDIO).count();
                assert_eq!(audio, usize::from(accepted));
                assert_eq!(voice.status().sent, u32::from(accepted));
                assert_eq!(voice.lock().source.is_some(), accepted);
            }
        }

        #[test]
        fn without_the_option_the_new_messages_are_not_even_read() {
            let voice = Voice::with_timing(timing());
            let link = attach(&voice, 1);
            voice.set_mute(Mute::Off);
            let first = voice.attention().unwrap();
            for flags in [BOTH, 1, BOTH] {
                ask(&link, flags);
                assert_eq!(voice.attention(), Some(first));
            }
            for broken in [&[0x0A, 200, 1][..], &[0x08, 1], &[0xFF]] {
                assert!(link.receive(SET_CONFIGURATION, broken).unwrap().is_none());
            }
            assert_eq!(voice.attention(), Some(first));
            let odd = [8, 0, 0x12, 2, 0x0A, 9];
            assert!(link.receive(EVENT_RESPONSE, &odd).unwrap().is_none());
            voice.offer_wake_word(WORD);
            assert!(link.receive(EVENT_RESPONSE, &odd).is_err());
        }

        #[test]
        fn what_ends_the_listening_wipes_the_history_at_once() {
            type End = fn(&Voice, &Link<'_>);
            let ends: [(&str, End); 13] = [
                ("mute", |voice, _| voice.set_mute(Mute::On)),
                ("unknown", |voice, _| voice.set_mute(Mute::Unknown)),
                ("muted for a moment", |voice, _| {
                    voice.set_mute(Mute::On);
                    voice.set_mute(Mute::Off);
                }),
                ("not asked", |_, link| ask(link, 1)),
                ("no audio over the connection", |_, link| ask(link, 8)),
                ("switched off", |_, link| {
                    link.receive(SET_CONFIGURATION, &[]).unwrap();
                }),
                ("unsubscribed", |_, link| {
                    link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                }),
                ("another client", |voice, _| {
                    mem::forget(attach(voice, 1));
                }),
                ("another client for a moment", |voice, _| {
                    drop(attach(voice, 1));
                    assert!(voice.attention().is_some());
                }),
                ("another client that is refused", |voice, link| {
                    let other = attach(voice, 1);
                    voice.step(link.id, &mut Sent::default()).unwrap();
                    link.receive(PING_RESPONSE, &[]).unwrap();
                    assert!(voice.lock().waiting.is_none());
                    drop(other);
                    assert!(voice.attention().is_some());
                }),
                ("a start", |voice, _| voice.start(1).unwrap()),
                ("the end", |voice, _| voice.close()),
                ("an answer", |voice, _| {
                    let mut inner = voice.lock();
                    inner.responding = true;
                }),
            ];
            for (name, end) in ends {
                let voice = Voice::with_timing(timing());
                voice.offer_wake_word(WORD);
                let wiped = Arc::new(AtomicUsize::new(0));
                let count = Arc::clone(&wiped);
                voice.on_forget(move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                });
                let wiped = || wiped.load(std::sync::atomic::Ordering::SeqCst);
                let link = attach(&voice, BOTH);
                voice.set_mute(Mute::Off);
                let attention = voice.attention().unwrap();
                assert_eq!(voice.retain(attention.epoch, || 5), Some(5));
                ask(&link, BOTH);
                assert_eq!(voice.attention(), Some(attention));
                assert_eq!(wiped(), 0, "{name}");
                end(&voice, &link);
                assert_eq!(wiped(), 1, "{name}");
                let late = voice.retain(attention.epoch, || panic!("{name}"));
                assert_eq!(late, None);
                voice.stop();
                assert_eq!(wiped(), 1, "{name}");
            }
        }

        #[test]
        fn the_word_is_sent_at_once_and_the_rest_at_the_pace_of_speech() {
            let mut slow = timing();
            slow.frame = Duration::from_millis(20);
            let (voice, _, mut client) = offering(slow, BOTH);
            let begun = Instant::now();
            wake(&voice, 46, 50);
            answered(&mut client, 46);
            let started = Instant::now();
            let times: Vec<_> = (0..96)
                .map(|_| {
                    client.expect(AUDIO);
                    started.elapsed()
                })
                .collect();
            assert!(times[45] < Duration::from_millis(400), "{:?}", times[45]);
            let live = times[95] - times[45];
            let whole = begun.elapsed();
            assert!(whole >= Duration::from_millis(980), "{whole:?}");
            assert!(live <= Duration::from_millis(1500), "{live:?}");
        }

        #[test]
        fn a_slow_client_gets_time_for_the_word_but_not_without_end() {
            let mut slow = timing();
            slow.frame = Duration::from_millis(10);
            slow.lag = Duration::from_millis(100);
            let voice = Voice::with_timing(slow);
            voice.offer_wake_word(WORD);
            let link = attach(&voice, BOTH);
            voice.set_mute(Mute::Off);
            wake(&voice, 40, MAX_FRAMES);
            let mut sent = Sent::default();
            voice.step(link.id, &mut sent).unwrap();
            link.receive(RUN_RESPONSE, &[]).unwrap();
            for _ in 0..40 {
                voice.step(link.id, &mut sent).unwrap();
            }
            assert_eq!(voice.status().sent, 40);
            thread::sleep(Duration::from_millis(200));
            voice.step(link.id, &mut sent).unwrap();
            assert_eq!(voice.status().sent, 41);
            thread::sleep(Duration::from_millis(200));
            voice.step(link.id, &mut sent).unwrap();
            assert_eq!(voice.status().sent, 41);
            assert!(voice.lock().source.is_none());
        }

        #[derive(Default)]
        struct Sent(Vec<(u32, Vec<u8>)>);

        impl Outlet for Sent {
            fn writable(&self) -> io::Result<bool> {
                Ok(true)
            }

            fn send(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
                self.0.push((kind, payload.to_vec()));
                Ok(())
            }

            fn send_first(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
                self.send(kind, payload)
            }
        }

        fn attach(voice: &Voice, flags: u64) -> Link<'_> {
            let link = voice.attach().unwrap();
            ask(&link, flags);
            link
        }

        fn ask(link: &Link<'_>, flags: u64) {
            let request = Message::default().bool(1, true).uint(2, flags).into_bytes();
            link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
        }

        #[test]
        fn no_order_of_events_sends_the_word_to_a_client_that_did_not_ask() {
            use std::collections::hash_map::DefaultHasher;
            use std::hash::Hasher;
            let (mut checked, mut plain, mut words) = (0, 0, 0);
            for seed in 0..400u64 {
                let mut fast = timing();
                fast.frame = Duration::ZERO;
                fast.drain = Duration::ZERO;
                let voice = Voice::with_timing(fast);
                voice.offer_wake_word(WORD);
                let link = attach(&voice, 1);
                let (mut asks, mut open, mut on) = (false, true, true);
                let mut carried = None;
                voice.set_mute(Mute::Off);
                for step in 0..120u64 {
                    let mut hasher = DefaultHasher::new();
                    hasher.write_u64(seed);
                    hasher.write_u64(step);
                    let dice = hasher.finish();
                    let kind = dice >> 8;
                    match dice % 12 {
                        0 => {
                            if kind.is_multiple_of(7) {
                                let stopped = link.receive(SUBSCRIBE_REQUEST, &[]);
                                assert!(
                                    !matches!(stopped, Ok(Some((_, stop))) if !stop.is_empty())
                                );
                            }
                            let flags = [BOTH, BOTH, BOTH | 4, 1, 8, 0][kind as usize % 6];
                            asks = flags & BOTH == BOTH;
                            let inner = voice.lock();
                            if flags & 1 != 0 && inner.held.is_some() {
                                carried = Some(inner.run);
                            }
                            drop(inner);
                            ask(&link, flags);
                        }
                        1 => {
                            open = !kind.is_multiple_of(4);
                            voice.set_mute(if open { Mute::Off } else { Mute::On });
                        }
                        2 | 3 => {
                            if let Some(attention) = voice.attention() {
                                assert_eq!(attention.audio, asks);
                                let _ = voice.wake_with(
                                    attention.epoch,
                                    WORD.phrase,
                                    attention.paired.filter(|_| kind.is_multiple_of(3)),
                                    || {
                                        assert!(open);
                                        assert!(asks && on);
                                        Some(opening_of(2 + (kind % 5_000) as u32, 6))
                                    },
                                );
                            }
                        }
                        4 => {
                            let _ = voice.start(4);
                        }
                        5 | 6 => {
                            let _ = link.receive(RUN_RESPONSE, &[]);
                        }
                        7 => {
                            let code = Message::default()
                                .string(1, "code")
                                .string(2, "duplicate_wake_up_detected");
                            let streams = Message::default()
                                .string(1, "tts_start_streaming")
                                .string(2, "1");
                            let event = if kind.is_multiple_of(5) {
                                EVENT_INTENT_PROGRESS
                            } else {
                                kind % 14
                            };
                            let event = Message::default()
                                .uint(1, event)
                                .bytes(2, &code.into_bytes())
                                .bytes(2, &streams.into_bytes());
                            let _ = link.receive(EVENT_RESPONSE, &event.into_bytes());
                        }
                        8 => {
                            let choice = if kind.is_multiple_of(3) {
                                Message::default()
                            } else {
                                Message::default().string(1, "okay_nabu")
                            };
                            let mine = voice.lock().owned_by(link.id);
                            on = if mine { !kind.is_multiple_of(3) } else { on };
                            link.receive(SET_CONFIGURATION, &choice.into_bytes())
                                .unwrap();
                        }
                        9 if kind.is_multiple_of(4) => voice.stop(),
                        _ => {}
                    }
                    let mut sent = Sent::default();
                    let _ = voice.step(link.id, &mut sent);
                    let inner = voice.lock();
                    for (kind, payload) in &sent.0 {
                        match *kind {
                            RUN_REQUEST if payload.is_empty() => {}
                            RUN_REQUEST => {
                                assert!(open);
                                let has = payload.windows(11).any(|p| p == b"\x32\x09okay_nabu");
                                assert_eq!(has, inner.audio.is_some());
                                assert!(!has || (asks && on));
                                checked += u32::from(has);
                                plain += u32::from(!has);
                            }
                            AUDIO => {
                                assert!(open);
                                let data = audio(payload);
                                if let Some(data) = data.filter(|data| {
                                    data[0] != LIVE && data[..] == [data[0]; FRAME_BYTES]
                                }) {
                                    let kept = asks || carried == Some(inner.run);
                                    assert!(kept && on, "{}", data[0]);
                                    words += 1;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            assert!(checked > 100 && plain > 100 && words > 100);
        }

        #[test]
        fn no_bytes_from_the_client_can_break_the_choice_or_the_event() {
            use std::collections::hash_map::DefaultHasher;
            use std::hash::Hasher;
            let voice = Voice::with_timing(timing());
            voice.offer_wake_word(WORD);
            let link = attach(&voice, BOTH);
            let good = Message::default().string(1, "okay_nabu").into_bytes();
            let (mut refused, mut taken) = (0, 0);
            for seed in 0..20_000u64 {
                let mut payload = good.clone();
                for round in 0..=seed % 3 {
                    let mut hasher = DefaultHasher::new();
                    hasher.write_u64(seed);
                    hasher.write_u64(round);
                    let dice = hasher.finish();
                    let place = (dice >> 16) as usize % payload.len().max(1);
                    match dice % 3 {
                        0 if !payload.is_empty() => payload[place] = (dice >> 8) as u8,
                        1 => payload.truncate(place),
                        _ => payload.insert(place.min(payload.len()), (dice >> 8) as u8),
                    }
                }
                for kind in [SET_CONFIGURATION, EVENT_RESPONSE] {
                    match link.receive(kind, &payload) {
                        Ok(answer) => {
                            assert!(answer.is_none());
                            taken += 1;
                        }
                        Err(_) => refused += 1,
                    }
                }
                assert_eq!(voice.status().phase, "idle");
            }
            assert!(refused > 1000 && taken > 1000);
            assert!(voice.status().subscribed);
        }

        #[cfg(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        ))]
        #[test]
        fn the_word_waits_for_the_ring_and_is_not_thrown_away() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            voice.set_ring(true);
            wake(&voice, 5, MAX_FRAMES);
            answered(&mut client, 5);
            wait_phase(&voice, "streaming");
            thread::sleep(Duration::from_millis(100));
            assert_eq!(voice.status().sent, 0);
            for _ in 0..3 {
                voice.confirm(voice.status().run, Instant::now());
            }
            for n in 0..5 {
                assert_eq!(audio(&client.expect(AUDIO)).unwrap(), [n; FRAME_BYTES]);
            }
            assert_eq!(audio(&client.expect(AUDIO)).unwrap(), [LIVE; FRAME_BYTES]);
        }

        #[test]
        fn mute_while_the_word_waits_sends_none_of_it() {
            let (voice, _, mut client) = offering(timing(), BOTH);
            wake(&voice, 40, MAX_FRAMES);
            assert_eq!(client.expect(RUN_REQUEST), wake_request(40));
            voice.set_mute(Mute::On);
            assert!(voice.lock().source.is_none());
            assert!(client.expect(RUN_REQUEST).is_empty());
            client.send(RUN_RESPONSE as u16, &[]);
            assert!(client.expect(RUN_REQUEST).is_empty());
            expect_silence(&mut client);
            assert_eq!(voice.status().sent, 0);
        }

        mod hold {
            use super::*;
            use std::collections::HashMap;

            struct Numbered {
                next: u32,
                history: u32,
                total: u32,
            }

            impl AudioSource for Numbered {
                fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
                    if self.next == self.total {
                        return Supply::End;
                    }
                    frame.fill(0);
                    frame[..4].copy_from_slice(&self.next.to_le_bytes());
                    self.next += 1;
                    Supply::Frame
                }

                fn capture(&self) -> Capture {
                    Capture::Running
                }

                #[cfg(any(
                    feature = "simulated-peripherals",
                    all(feature = "panel-ring", opendot_ul9)
                ))]
                fn discard(&mut self) {
                    self.total = self.next;
                }

                fn queued(&self) -> u32 {
                    self.history.saturating_sub(self.next)
                }
            }

            fn wake_numbered(voice: &Voice, history: u32, total: u32) -> bool {
                let Some(attention) = voice.attention() else {
                    return false;
                };
                voice
                    .wake_with(attention.epoch, WORD.phrase, None, || {
                        Some(Opening {
                            source: Box::new(Numbered {
                                next: 0,
                                history,
                                total,
                            }),
                            audio: WakeAudio {
                                bytes: history * FRAME_BYTES as u32,
                                probability: 250,
                                cutoff: 247,
                            },
                        })
                    })
                    .is_ok()
            }

            fn running<'a>(voice: &'a Voice, frames: u32) -> (Link<'a>, Sent) {
                voice.offer_wake_word(WORD);
                let link = attach(voice, BOTH);
                voice.set_mute(Mute::Off);
                assert!(wake_numbered(voice, 8, 30));
                let mut sent = Sent::default();
                voice.step(link.id, &mut sent).unwrap();
                link.receive(RUN_RESPONSE, &[]).unwrap();
                for _ in 0..frames {
                    voice.step(link.id, &mut sent).unwrap();
                }
                assert_eq!(voice.status().sent, frames);
                (link, sent)
            }

            fn dropped(link: &Link<'_>) -> Reply {
                link.receive(SUBSCRIBE_REQUEST, &[]).unwrap()
            }

            fn back(link: &Link<'_>, flags: u64) -> Reply {
                let request = Message::default().bool(1, true).uint(2, flags).into_bytes();
                link.receive(SUBSCRIBE_REQUEST, &request).unwrap()
            }

            fn steps(voice: &Voice, link: &Link<'_>, count: u32) -> Sent {
                let mut sent = Sent::default();
                for _ in 0..count {
                    voice.step(link.id, &mut sent).unwrap();
                }
                sent
            }

            fn stop() -> Reply {
                Some((RUN_REQUEST, Vec::new()))
            }

            fn expire(voice: &Voice) {
                *voice.lock().held.as_mut().unwrap() = Instant::now();
            }

            fn numbers_of(sent: &Sent) -> Vec<u32> {
                sent.0
                    .iter()
                    .filter(|(kind, _)| *kind == AUDIO)
                    .filter_map(|(_, payload)| audio(payload))
                    .map(|data| u32::from_le_bytes(data[..4].try_into().unwrap()))
                    .collect()
            }

            fn captured(sent: &Sent) -> bool {
                sent.0.iter().any(|(kind, payload)| {
                    *kind == AUDIO || (*kind == RUN_REQUEST && !payload.is_empty())
                })
            }

            fn run_requests(sent: &Sent) -> usize {
                sent.0
                    .iter()
                    .filter(|(kind, payload)| *kind == RUN_REQUEST && !payload.is_empty())
                    .count()
            }

            #[test]
            fn nothing_captured_leaves_while_the_run_is_held() {
                for (frames, heard) in [(0, false), (3, false), (12, false), (3, true)] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, frames);
                    if heard {
                        told(&link, EVENT_STT_VAD_END);
                    }
                    let phase = voice.status().phase;
                    assert_eq!(dropped(&link), None);
                    let sent = steps(&voice, &link, 30);
                    assert!(!captured(&sent));
                    assert!(sent.0.iter().all(|(kind, _)| *kind == PING_REQUEST));
                    assert_eq!(voice.status().sent, frames);
                    assert_eq!(voice.status().phase, phase);
                    assert_eq!(voice.attention(), None);
                    assert!(voice.start(1).is_err());
                    let held = voice.lock().held.unwrap();
                    let wait = voice.step(link.id, &mut Sent::default()).unwrap();
                    assert!(wait.until.unwrap() <= held);
                    assert!(!wait.writable || heard);
                }
            }

            #[test]
            fn the_run_goes_on_where_it_stopped() {
                for frames in [0, 1, 7, 8, 9, 29, 30] {
                    let voice = Voice::with_timing(at_once());
                    let (link, mut sent) = running(&voice, frames);
                    let epoch = voice.lock().epoch;
                    assert_eq!(dropped(&link), None);
                    for _ in 0..5 {
                        voice.step(link.id, &mut sent).unwrap();
                    }
                    assert_eq!(back(&link, BOTH), None);
                    assert!(voice.lock().held.is_none());
                    assert_eq!(voice.lock().epoch, epoch);
                    for _ in 0..40 {
                        voice.step(link.id, &mut sent).unwrap();
                    }
                    assert_eq!(numbers_of(&sent), (0..30).collect::<Vec<_>>());
                    assert_eq!(run_requests(&sent), 1);
                    let ends = sent
                        .0
                        .iter()
                        .filter(|(kind, payload)| *kind == AUDIO && audio(payload).is_none());
                    assert_eq!(ends.count(), 1);
                    assert!(
                        sent.0
                            .iter()
                            .all(|(kind, payload)| { *kind != RUN_REQUEST || !payload.is_empty() })
                    );
                    assert!(voice.lock().owned_by(link.id));
                    assert!(voice.lock().waiting.is_none());
                    assert!(voice.lock().owed.is_empty());
                    assert!(!voice.status().reconnecting);
                }
            }

            #[test]
            fn the_run_keeps_its_wake_audio_without_the_new_wish() {
                for frames in [0, 3, 9] {
                    let voice = Voice::with_timing(at_once());
                    let (link, mut sent) = running(&voice, frames);
                    assert_eq!(dropped(&link), None);
                    assert_eq!(back(&link, 1), None);
                    for _ in 0..40 {
                        voice.step(link.id, &mut sent).unwrap();
                    }
                    assert_eq!(numbers_of(&sent), (0..30).collect::<Vec<_>>());
                    told(&link, EVENT_RUN_END);
                    assert!(!voice.attention().unwrap().audio);
                }
            }

            #[test]
            fn other_changes_still_cut_the_wake_audio_of_a_run_that_went_on() {
                type Change = fn(&Link<'_>);
                let words_off: Change = |link| {
                    link.receive(SET_CONFIGURATION, &[]).unwrap();
                };
                let no_api_audio: Change = |link| ask(link, 8);
                let no_wake_audio: Change = |link| ask(link, 1);
                for (flags, change) in [
                    (BOTH, words_off),
                    (1, words_off),
                    (BOTH, no_api_audio),
                    (1, no_api_audio),
                    (BOTH, no_wake_audio),
                ] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, 3);
                    assert_eq!(dropped(&link), None);
                    assert_eq!(back(&link, flags), None);
                    change(&link);
                    assert_eq!(voice.status().phase, "aborting");
                    assert!(voice.lock().source.is_none());
                    assert!(numbers_of(&steps(&voice, &link, 5)).is_empty());
                }
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                ask(&link, 1);
                assert_eq!(voice.status().phase, "aborting");
            }

            fn released(voice: &Voice, link: &Link<'_>) {
                let inner = voice.lock();
                assert!(inner.held.is_none());
                assert!(inner.source.is_none());
                assert!(inner.losses.iter().any(|lost| lost.link == link.id));
                assert!(!inner.owned_by(link.id) || inner.reconnecting());
            }

            #[test]
            fn a_hold_that_ends_is_a_release() {
                for frames in [0, 3] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, frames);
                    assert_eq!(dropped(&link), None);
                    expire(&voice);
                    let sent = steps(&voice, &link, 3);
                    assert_eq!(sent.0, [(RUN_REQUEST, Vec::new())]);
                    released(&voice, &link);
                    assert!(voice.lock().owner.is_none());
                    assert!(!voice.lock().owed.is_empty());
                    assert_eq!(back(&link, BOTH), None);
                    assert!(voice.status().reconnecting);
                    assert_eq!(voice.start(1), Err(Refused::Reconnecting));
                    told(&link, EVENT_RUN_END);
                    assert!(voice.attention().is_some());
                }
                type Late = fn(&Link<'_>) -> Reply;
                let again: Late = |link| back(link, BOTH);
                let twice: Late = dropped;
                let pong: Late = |link| link.receive(PING_RESPONSE, &[]).unwrap();
                for late in [again, twice, pong] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, 3);
                    assert_eq!(dropped(&link), None);
                    expire(&voice);
                    assert_eq!(late(&link), stop());
                    released(&voice, &link);
                    assert!(!captured(&steps(&voice, &link, 3)));
                }
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                assert_eq!(dropped(&link), None);
                assert_eq!(back(&link, 8), stop());
                released(&voice, &link);
                assert!(voice.lock().owner.is_none());
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                assert_eq!(dropped(&link), None);
                let id = link.id;
                drop(link);
                assert!(voice.lock().held.is_none());
                assert!(voice.lock().owner.is_none());
                assert!(voice.lock().owed.is_empty());
                assert!(voice.lock().source.is_none());
                assert!(voice.lock().losses.iter().any(|lost| lost.link == id));
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                assert_eq!(dropped(&link), None);
                voice.close();
                let sent = steps(&voice, &link, 3);
                assert_eq!(sent.0, [(RUN_REQUEST, Vec::new())]);
                assert!(voice.lock().owner.is_none());
                assert!(voice.lock().held.is_none());
            }

            #[test]
            fn a_waiting_client_ends_the_hold() {
                for ping in [false, true] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, 3);
                    assert_eq!(dropped(&link), None);
                    let other = attach(&voice, BOTH);
                    assert!(voice.lock().owned_by(link.id));
                    if ping {
                        assert_eq!(link.receive(PING_RESPONSE, &[]).unwrap(), stop());
                    } else {
                        let sent = steps(&voice, &link, 3);
                        assert_eq!(sent.0, [(RUN_REQUEST, Vec::new())]);
                    }
                    released(&voice, &link);
                    assert!(voice.lock().owned_by(other.id));
                    assert!(voice.lock().waiting.is_none());
                }
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                let other = attach(&voice, BOTH);
                assert_eq!(dropped(&link), stop());
                assert!(voice.lock().owned_by(other.id));
                assert!(voice.lock().held.is_none());
            }

            #[test]
            fn mute_stop_and_an_error_cut_a_held_run_for_good() {
                type Cut = fn(&Voice, &Link<'_>);
                let mute: Cut = |voice, _| voice.set_mute(Mute::On);
                let mute_and_back: Cut = |voice, _| {
                    voice.set_mute(Mute::On);
                    voice.set_mute(Mute::Off);
                };
                let stopped: Cut = |voice, _| voice.stop();
                let error: Cut = |_, link| told(link, EVENT_ERROR);
                for cut in [mute, mute_and_back, stopped, error] {
                    for noticed in [false, true] {
                        for frames in [0, 3] {
                            let voice = Voice::with_timing(at_once());
                            let (link, _) = running(&voice, frames);
                            assert_eq!(dropped(&link), None);
                            cut(&voice, &link);
                            assert!(voice.lock().source.is_none());
                            let mut sent = Sent::default();
                            if noticed {
                                voice.step(link.id, &mut sent).unwrap();
                                assert_eq!(sent.0, [(RUN_REQUEST, Vec::new())]);
                                assert_eq!(back(&link, BOTH), None);
                            } else {
                                assert_eq!(back(&link, BOTH), stop());
                            }
                            assert!(voice.status().reconnecting);
                            sent.0.clear();
                            for _ in 0..10 {
                                voice.step(link.id, &mut sent).unwrap();
                            }
                            assert!(!captured(&sent));
                            assert_eq!(voice.status().sent, frames);
                        }
                    }
                }
            }

            #[cfg(any(
                feature = "simulated-peripherals",
                feature = "simulated-voice-input",
                all(feature = "ul9-button", opendot_ul9)
            ))]
            #[test]
            fn a_press_over_a_new_subscription_still_stops_the_run() {
                for again in [false, true] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, 3);
                    let press = voice.action_press();
                    assert_eq!(dropped(&link), None);
                    if again {
                        assert_eq!(back(&link, 1), None);
                    }
                    assert_eq!(voice.action_release(&press), Ok(()));
                    let sent = steps(&voice, &link, 5);
                    assert_eq!(sent.0, [(RUN_REQUEST, Vec::new())]);
                }
            }

            #[cfg(any(
                feature = "simulated-peripherals",
                feature = "simulated-voice-input",
                all(feature = "ul9-button", opendot_ul9)
            ))]
            #[test]
            fn a_press_that_began_without_a_subscription_starts_one_run_after_it() {
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                assert_eq!(dropped(&link), None);
                told(&link, EVENT_RUN_END);
                let press = voice.action_press();
                assert!(!captured(&steps(&voice, &link, 3)));
                assert_eq!(back(&link, BOTH), None);
                assert_eq!(voice.action_release(&press), Ok(()));
                assert_eq!(run_requests(&steps(&voice, &link, 3)), 1);
            }

            #[test]
            fn no_wake_word_chosen_while_held_wipes_what_was_not_sent() {
                for (frames, goes_on) in [(3, false), (12, true)] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, frames);
                    assert_eq!(dropped(&link), None);
                    link.receive(SET_CONFIGURATION, &[]).unwrap();
                    assert_eq!(voice.lock().source.is_some(), goes_on);
                    let reply = back(&link, BOTH);
                    assert_eq!(reply, if goes_on { None } else { stop() });
                    assert_eq!(captured(&steps(&voice, &link, 5)), goes_on);
                }
            }

            #[test]
            fn the_time_held_counts_as_falling_behind() {
                for (lag, goes_on) in [(300, false), (5000, true)] {
                    let mut slow = at_once();
                    slow.lag = Duration::from_millis(lag);
                    let voice = Voice::with_timing(slow);
                    let (link, _) = running(&voice, 12);
                    assert_eq!(dropped(&link), None);
                    thread::sleep(Duration::from_millis(350));
                    assert!(!captured(&steps(&voice, &link, 1)));
                    assert_eq!(back(&link, BOTH), None);
                    let sent = steps(&voice, &link, 3);
                    assert_eq!(captured(&sent), goes_on);
                    assert_eq!(sent.0.contains(&(RUN_REQUEST, Vec::new())), !goes_on);
                }
            }

            #[test]
            fn a_run_that_ends_or_is_rejected_while_held_is_not_released() {
                for noticed in [false, true] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, 3);
                    assert_eq!(dropped(&link), None);
                    told(&link, EVENT_RUN_END);
                    if noticed {
                        assert!(!captured(&steps(&voice, &link, 3)));
                    }
                    assert_eq!(voice.status().phase, "idle");
                    assert!(voice.lock().held.is_some());
                    assert_eq!(voice.attention(), None);
                    assert_eq!(back(&link, BOTH), None);
                    assert!(!voice.status().reconnecting);
                    assert!(voice.attention().is_some());
                    assert!(wake_numbered(&voice, 2, 4));
                    let mut sent = steps(&voice, &link, 1);
                    link.receive(RUN_RESPONSE, &[]).unwrap();
                    for _ in 0..6 {
                        voice.step(link.id, &mut sent).unwrap();
                    }
                    assert_eq!(numbers_of(&sent), [0, 1, 2, 3]);
                }
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                assert_eq!(dropped(&link), None);
                told(&link, EVENT_RUN_END);
                expire(&voice);
                assert!(steps(&voice, &link, 3).0.is_empty());
                assert!(voice.lock().owner.is_none());
                assert!(!voice.status().reconnecting);
                for code in ["", "duplicate_wake_up_detected"] {
                    let voice = Voice::with_timing(at_once());
                    let (link, _) = running(&voice, 3);
                    assert_eq!(dropped(&link), None);
                    if code.is_empty() {
                        told(&link, EVENT_WAKE_WORD_REJECTED);
                    } else {
                        let data = Message::default().string(1, "code").string(2, code);
                        let event = Message::default()
                            .uint(1, EVENT_ERROR)
                            .bytes(2, &data.into_bytes());
                        link.receive(EVENT_RESPONSE, &event.into_bytes()).unwrap();
                    }
                    assert_eq!(voice.status().phase, "awaiting the end");
                    assert!(!captured(&steps(&voice, &link, 3)));
                    assert!(voice.lock().held.is_some());
                    assert_eq!(back(&link, BOTH), None);
                    assert!(!captured(&steps(&voice, &link, 3)));
                    told(&link, EVENT_RUN_END);
                    assert!(voice.attention().is_some());
                }
            }

            #[test]
            fn the_time_limits_of_a_run_go_on_while_it_is_held() {
                for heard in [false, true] {
                    for noticed in [false, true] {
                        let mut short = at_once();
                        if heard {
                            short.end = Duration::from_millis(50);
                        } else {
                            short.run = Duration::from_millis(50);
                        }
                        let voice = Voice::with_timing(short);
                        let (link, _) = running(&voice, 2);
                        if heard {
                            told(&link, EVENT_STT_VAD_END);
                        }
                        assert_eq!(dropped(&link), None);
                        thread::sleep(Duration::from_millis(80));
                        let mut sent = Sent::default();
                        if noticed {
                            voice.step(link.id, &mut sent).unwrap();
                        }
                        let answer = back(&link, BOTH);
                        for _ in 0..5 {
                            voice.step(link.id, &mut sent).unwrap();
                        }
                        assert!(!captured(&sent));
                        assert!(answer == stop() || sent.0.contains(&(RUN_REQUEST, Vec::new())));
                        let phase = if noticed { "idle" } else { "draining" };
                        assert_eq!(voice.status().phase, phase);
                        assert_eq!(voice.status().reconnecting, noticed);
                    }
                }
                let mut short = at_once();
                short.verdict = Duration::from_millis(50);
                let voice = Voice::with_timing(short);
                let (link, _) = running(&voice, 2);
                assert_eq!(dropped(&link), None);
                thread::sleep(Duration::from_millis(80));
                assert_eq!(back(&link, BOTH), None);
                let sent = steps(&voice, &link, 3);
                assert!(!captured(&sent));
                assert!(sent.0.contains(&(RUN_REQUEST, Vec::new())));
            }

            #[test]
            fn repeated_unsubscriptions_do_not_lengthen_a_hold() {
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                assert_eq!(dropped(&link), None);
                let first = voice.lock().held.unwrap();
                thread::sleep(Duration::from_millis(5));
                assert_eq!(dropped(&link), None);
                assert_eq!(voice.lock().held, Some(first));
                let mut short = at_once();
                short.run = Duration::from_millis(100);
                let voice = Voice::with_timing(short);
                voice.offer_wake_word(WORD);
                let link = attach(&voice, BOTH);
                voice.set_mute(Mute::Off);
                assert!(wake_numbered(&voice, 1, u32::MAX));
                let mut sent = steps(&voice, &link, 1);
                link.receive(RUN_RESPONSE, &[]).unwrap();
                let started = Instant::now();
                while voice.status().phase == "streaming" {
                    assert!(started.elapsed() < Duration::from_secs(5));
                    dropped(&link);
                    back(&link, BOTH);
                    voice.step(link.id, &mut sent).unwrap();
                }
            }

            #[test]
            fn an_unsubscription_outside_an_answered_run_is_not_held() {
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                voice.stop();
                assert_eq!(dropped(&link), stop());
                assert!(voice.lock().owner.is_none());
                assert!(voice.lock().held.is_none());
                let voice = Voice::with_timing(at_once());
                let (link, _) = running(&voice, 3);
                voice.stop();
                steps(&voice, &link, 1);
                assert_eq!(voice.status().phase, "draining");
                assert_eq!(dropped(&link), None);
                assert!(voice.lock().owner.is_none());
                let voice = Voice::with_timing(at_once());
                let link = attach(&voice, BOTH);
                assert_eq!(dropped(&link), None);
                assert!(voice.lock().owner.is_none());
                let voice = Voice::with_timing(at_once());
                voice.offer_wake_word(WORD);
                let link = attach(&voice, BOTH);
                voice.set_mute(Mute::Off);
                assert!(wake_numbered(&voice, 1, 4));
                steps(&voice, &link, 1);
                assert!(link.receive(SUBSCRIBE_REQUEST, &[]).is_err());
                assert!(voice.lock().held.is_none());
            }

            #[test]
            fn no_order_of_events_loses_or_doubles_audio_of_a_held_run() {
                use std::collections::hash_map::DefaultHasher;
                use std::hash::Hasher;
                let (mut resumed, mut ran_out, mut frames, mut answers, mut lost) = (0, 0, 0, 0, 0);
                for seed in 0..400u64 {
                    let mut fast = timing();
                    fast.frame = Duration::ZERO;
                    fast.drain = Duration::ZERO;
                    let voice = Voice::with_source(
                        fast,
                        Box::new(|total| {
                            Some(Box::new(Numbered {
                                next: 0,
                                history: 0,
                                total,
                            }))
                        }),
                    );
                    voice.offer_wake_word(WORD);
                    let mut current = Some(attach(&voice, BOTH));
                    voice.set_mute(Mute::Off);
                    let (mut subscribed, mut muted, mut unreported) = (true, false, 0);
                    let mut next = HashMap::new();
                    for step in 0..300u64 {
                        let mut hasher = DefaultHasher::new();
                        hasher.write_u64(seed);
                        hasher.write_u64(step);
                        let dice = hasher.finish();
                        let kind = dice >> 8;
                        let link = current.as_ref().unwrap();
                        let responding = voice.lock().responding;
                        let mut sent = Sent::default();
                        let mut broken = false;
                        match dice % 16 {
                            0 | 1 => {
                                subscribed = false;
                                match link.receive(SUBSCRIBE_REQUEST, &[]) {
                                    Ok(reply) => sent.0.extend(reply),
                                    Err(_) => broken = true,
                                }
                            }
                            2 | 3 => {
                                let flags = [BOTH, BOTH, 1, BOTH | 4, 4, 8][kind as usize % 6];
                                subscribed |= flags & (1 | 4) != 0;
                                let held = voice.lock().held.is_some();
                                sent.0.extend(back(link, flags));
                                let inner = voice.lock();
                                resumed += u32::from(
                                    held && inner.held.is_none()
                                        && matches!(inner.phase, Phase::Streaming { .. }),
                                );
                            }
                            4 => {
                                muted = kind.is_multiple_of(5);
                                voice.set_mute(if muted { Mute::On } else { Mute::Off });
                            }
                            5 if kind.is_multiple_of(5) => voice.stop(),
                            6 => {
                                wake_numbered(&voice, (kind % 12) as u32, 12 + (kind % 17) as u32);
                            }
                            7 | 8 => match link.receive(RUN_RESPONSE, &[]) {
                                Ok(reply) => sent.0.extend(reply),
                                Err(_) => broken = true,
                            },
                            9 => {
                                let code = Message::default()
                                    .string(1, "code")
                                    .string(2, "duplicate_wake_up_detected");
                                let event = [
                                    EVENT_RUN_END,
                                    EVENT_RUN_END,
                                    EVENT_ERROR,
                                    EVENT_STT_VAD_END,
                                    EVENT_TTS_START,
                                    EVENT_TTS_START,
                                    EVENT_WAKE_WORD_END,
                                    EVENT_WAKE_WORD_REJECTED,
                                    EVENT_RUN_START,
                                ][kind as usize % 9];
                                let event = Message::default()
                                    .uint(1, event)
                                    .bytes(2, &code.into_bytes());
                                link.receive(EVENT_RESPONSE, &event.into_bytes()).unwrap();
                            }
                            10 if kind.is_multiple_of(8) => broken = true,
                            11 => {
                                if voice.lock().held.is_some() && kind.is_multiple_of(3) {
                                    expire(&voice);
                                    ran_out += 1;
                                }
                            }
                            12 => match link.receive(PING_RESPONSE, &[]) {
                                Ok(reply) => sent.0.extend(reply),
                                Err(_) => broken = true,
                            },
                            _ => {}
                        }
                        unreported += i32::from(!responding && voice.lock().responding);
                        broken |= voice.step(link.id, &mut sent).is_err();
                        for (kind, payload) in &sent.0 {
                            match *kind {
                                AUDIO => {
                                    assert!(subscribed && !muted, "{seed} {step}");
                                    if let Some(data) = audio(payload) {
                                        let number =
                                            u32::from_le_bytes(data[..4].try_into().unwrap());
                                        let run = voice.lock().run;
                                        let expected = next.entry(run).or_insert(0);
                                        assert_eq!(number, *expected, "{seed} {step}");
                                        *expected += 1;
                                        frames += 1;
                                    }
                                }
                                RUN_REQUEST if !payload.is_empty() => {
                                    assert!(subscribed && !muted, "{seed} {step}");
                                }
                                RESPONSE_FINISHED => {
                                    unreported -= 1;
                                    answers += 1;
                                    assert!(unreported >= 0, "{seed} {step}");
                                }
                                _ => {}
                            }
                        }
                        if broken {
                            lost += 1;
                            subscribed = false;
                            drop(current.take());
                            current = Some(voice.attach().unwrap());
                        }
                    }
                    let link = current.as_ref().unwrap();
                    voice.set_mute(Mute::Off);
                    back(link, BOTH);
                    let words = Message::default().string(1, "okay_nabu").into_bytes();
                    link.receive(SET_CONFIGURATION, &words).unwrap();
                    for _ in 0..4 {
                        let _ = link.receive(RUN_RESPONSE, &[]);
                        told(link, EVENT_RUN_END);
                        voice.step(link.id, &mut Sent::default()).unwrap();
                    }
                    assert!(wake_numbered(&voice, 2, 4), "{seed}: {}", voice.status());
                    let sent = steps(&voice, link, 1);
                    assert_eq!(run_requests(&sent), 1, "{seed}: {}", voice.status());
                }
                assert!(
                    resumed > 100 && ran_out > 50 && frames > 1000 && answers > 10 && lost > 100,
                    "{resumed} {ran_out} {frames} {answers} {lost}"
                );
            }
        }
    }

    mod probe_deadline {
        use super::*;

        fn subscribe(voice: &Voice) -> Link<'_> {
            let link = voice.attach().unwrap();
            let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
            link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
            link
        }

        fn streaming(voice: &Voice) -> Link<'_> {
            let link = subscribe(voice);
            voice.set_mute(Mute::Off);
            voice.start(3).unwrap();
            let mut sent = Recorder(Vec::new());
            voice.step(link.id, &mut sent).unwrap();
            assert_eq!(sent.0, [RUN_REQUEST]);
            link.receive(RUN_RESPONSE, &[]).unwrap();
            link
        }

        #[test]
        fn late_pong_before_next_step_stops_streaming() {
            let voice = Voice::with_timing(timing());
            let link = streaming(&voice);
            let mut sent = Recorder(Vec::new());
            voice.step(link.id, &mut sent).unwrap();
            assert_eq!(sent.0, [PING_REQUEST, AUDIO]);
            voice.lock().probe.as_mut().unwrap().since = Instant::now() - voice.timing.answer;
            link.receive(PING_RESPONSE, &[]).unwrap();
            voice.step(link.id, &mut sent).unwrap();
            assert_eq!(sent.0, [PING_REQUEST, AUDIO, RUN_REQUEST, PING_REQUEST]);
            assert!(voice.lock().source.is_none());
            link.receive(PING_RESPONSE, &[]).unwrap();
            let end = Message::default().uint(1, EVENT_RUN_END).into_bytes();
            link.receive(EVENT_RESPONSE, &end).unwrap();
            voice.start(1).unwrap();
            voice.step(link.id, &mut sent).unwrap();
            assert_eq!(sent.0.last(), Some(&RUN_REQUEST));
        }

        #[test]
        fn late_pong_cannot_cancel_a_due_handover() {
            let voice = Voice::with_timing(timing());
            let old = subscribe(&voice);
            let new = subscribe(&voice);
            let mut sent = Recorder(Vec::new());
            voice.step(old.id, &mut sent).unwrap();
            assert_eq!(sent.0, [PING_REQUEST]);
            voice.lock().waiting.as_mut().unwrap().since = Instant::now() - voice.timing.claim;
            assert_eq!(
                old.receive(PING_RESPONSE, &[]).unwrap_err().kind(),
                ErrorKind::TimedOut
            );
            drop(old);
            assert!(voice.lock().owned_by(new.id));
        }

        #[test]
        fn unanswered_stream_hands_over_at_default_deadlines() {
            let (voice, addr, mut old) = ready(Timing::default());
            voice.start(MAX_FRAMES).unwrap();
            old.answers_pings = false;
            let accepted = Instant::now();
            accept(&mut old);
            assert!(old.expect(PING_REQUEST).is_empty());
            let first_probe = accepted.elapsed();
            let mut frames = 0;
            loop {
                let (kind, payload) = old.receive().unwrap();
                if kind == RUN_REQUEST {
                    assert!(payload.is_empty());
                    break;
                }
                assert_eq!(kind, AUDIO);
                assert_eq!(audio(&payload).unwrap().len(), FRAME_BYTES);
                frames += 1;
            }
            assert_eq!(frames, check_cut(&voice));
            assert!(frames > 0);
            assert!(voice.timing.frame * (frames - 1) < first_probe + voice.timing.answer);
            let mut next = connect(addr);
            let before = Instant::now();
            super::subscribe(&mut next, 4);
            expect_silence(&mut next);
            assert!(!old.is_quiet(Duration::from_secs(13)));
            expect_close(&mut old);
            let elapsed = before.elapsed();
            assert!(elapsed >= Duration::from_secs(10));
            wait_phase(&voice, "idle");
            expect_silence(&mut next);
            super::finish_lost_run(&voice, &mut next);
            full_run(&voice, &mut next, 3);
            eprintln!("handover after {elapsed:?}, old frames={frames}");
        }

        struct Slow;
        impl AudioSource for Slow {
            fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
                thread::sleep(Duration::from_millis(40));
                frame.fill(7);
                Supply::Frame
            }

            fn capture(&self) -> Capture {
                Capture::Running
            }

            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            fn discard(&mut self) {}
        }

        #[test]
        fn deadline_during_read_discards_the_frame() {
            let mut short = timing();
            short.answer = Duration::from_millis(20);
            let voice = Voice::with_source(short, Box::new(|_| Some(Box::new(Slow))));
            let link = streaming(&voice);
            let mut sent = Recorder(Vec::new());
            voice.step(link.id, &mut sent).unwrap();
            assert_eq!(sent.0, [PING_REQUEST, RUN_REQUEST]);
            assert_eq!(voice.status().sent, 0);
            assert!(voice.lock().source.is_none());
        }
    }

    #[test]
    fn closing_before_the_request_sends_nothing() {
        let voice = Voice::with_timing(timing());
        let link = voice.attach().unwrap();
        let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
        link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
        voice.set_mute(Mute::Off);
        voice.start(5).unwrap();
        voice.close();
        let mut sent = Recorder(Vec::new());
        voice.step(link.id, &mut sent).unwrap();
        assert_eq!(sent.0, []);
        assert!(voice.is_done(link.id));
        drop(link);
        check_closed(&voice, Instant::now(), PROMPT);
    }

    #[test]
    fn closing_while_idle_is_quick_and_final() {
        let (voice, addr, mut client) = ready(timing());
        let mut other = connect(addr);
        let asked = Instant::now();
        voice.close();
        assert_eq!(voice.start(1), Err(Refused::Stopping));
        assert!(command(&voice, "start 1").is_err());
        assert!(command(&voice, "mute off").is_err());
        expect_close(&mut client);
        check_closed(&voice, asked, PROMPT);
        let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
        other.send(SUBSCRIBE_REQUEST as u16, &request);
        expect_close(&mut other);
        assert!(!voice.status().subscribed);
        let mut refused = TcpStream::connect(addr).unwrap();
        refused
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(refused.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn closing_cuts_a_run_before_its_first_frame() {
        for answered in [true, false] {
            let (voice, _, mut client) = ready(timing());
            voice.start(10).unwrap();
            assert_eq!(client.expect(RUN_REQUEST), run_request(None));
            let asked = Instant::now();
            voice.close();
            assert!(client.expect(RUN_REQUEST).is_empty());
            if answered {
                client.send(RUN_RESPONSE as u16, &[]);
                assert!(client.expect(RUN_REQUEST).is_empty());
                event(&mut client, EVENT_RUN_END);
            } else {
                let error = Message::default().bool(2, true).into_bytes();
                client.send(RUN_RESPONSE as u16, &error);
            }
            expect_close(&mut client);
            check_closed(&voice, asked, PROMPT);
            assert_eq!(voice.status().sent, 0);
        }
    }

    #[test]
    fn closing_cuts_a_run_in_the_middle_once() {
        type Act = fn(&Voice);
        let nothing: Act = |_| {};
        let cases: [(Act, Act); 5] = [
            (nothing, nothing),
            (nothing, Voice::close),
            (nothing, |voice| console(voice, &mut io::empty())),
            (Voice::stop, nothing),
            (|voice| voice.set_mute(Mute::On), nothing),
        ];
        for (before, after) in cases {
            let (voice, _, mut client) = ready(timing());
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            let wanted = expected(MAX_FRAMES);
            for frame in &wanted[..5] {
                assert_eq!(audio(&client.expect(AUDIO)).as_ref(), Some(frame));
            }
            before(&voice);
            let asked = Instant::now();
            voice.close();
            assert!(voice.lock().source.is_none());
            let deadline = voice.closing();
            after(&voice);
            assert_eq!(voice.closing(), deadline);
            let sent = voice.status().sent as usize;
            for frame in &wanted[5..sent] {
                assert_eq!(audio(&client.expect(AUDIO)).as_ref(), Some(frame));
            }
            assert!(client.expect(RUN_REQUEST).is_empty());
            event(&mut client, EVENT_RUN_END);
            expect_close(&mut client);
            check_closed(&voice, asked, PROMPT);
            assert_eq!(voice.status().sent as usize, sent);
        }
    }

    #[test]
    fn closing_leaves_a_complete_command_alone() {
        type Act = fn(&Voice);
        let acts: [Act; 4] = [
            |_| {},
            Voice::close,
            Voice::stop,
            |voice| console(voice, &mut io::empty()),
        ];
        for act in acts {
            for heard_enough in [false, true] {
                let (voice, _, mut client) = ready(timing());
                voice
                    .start(if heard_enough { MAX_FRAMES } else { 2 })
                    .unwrap();
                accept(&mut client);
                client.expect(AUDIO);
                if heard_enough {
                    event(&mut client, EVENT_STT_VAD_END);
                }
                wait_phase(&voice, "awaiting the end");
                let asked = Instant::now();
                voice.close();
                act(&voice);
                assert_eq!(voice.status().phase, "awaiting the end");
                event(&mut client, EVENT_TTS_START);
                event(&mut client, EVENT_RUN_END);
                let mut kinds = Vec::new();
                while let Some((kind, _)) = client.receive() {
                    kinds.push(kind);
                }
                assert!(!kinds.contains(&RUN_REQUEST));
                assert_eq!(kinds.last(), Some(&RESPONSE_FINISHED));
                check_closed(&voice, asked, PROMPT);
            }
        }
    }

    #[test]
    fn closing_does_not_wait_long_for_the_end() {
        for complete in [false, true] {
            let mut quick = timing();
            quick.close = Duration::from_millis(300);
            let (voice, _, mut client) = ready(quick);
            voice.start(if complete { 1 } else { MAX_FRAMES }).unwrap();
            accept(&mut client);
            client.expect(AUDIO);
            if complete {
                assert_eq!(client.expect(AUDIO), [0x10, 1]);
                wait_phase(&voice, "awaiting the end");
            }
            let asked = Instant::now();
            voice.close();
            thread::sleep(Duration::from_millis(100));
            voice.close();
            check_closed(&voice, asked, PROMPT);
            assert!(asked.elapsed() >= Duration::from_millis(300));
            let mut stops = 0;
            while let Some((kind, payload)) = client.receive() {
                stops += u32::from(is_stop(kind, &payload));
            }
            assert_eq!(stops, u32::from(!complete));
        }
    }

    #[test]
    fn closing_on_a_stalled_client_is_bounded_and_keeps_the_frames_whole() {
        for recovers in [false, true] {
            let mut quick = timing();
            quick.frame = Duration::from_micros(100);
            quick.close = Duration::from_millis(if recovers { 5000 } else { 500 });
            let (voice, addr, _) = stalling(Duration::from_secs(60), quick);
            let mut client = stall(&voice, addr);
            wait_full(&voice);
            let asked = Instant::now();
            voice.close();
            wait_phase(&voice, "draining");
            assert!(asked.elapsed() < PROMPT);
            let sent = voice.status().sent;
            assert!(sent < MAX_FRAMES);
            if !recovers {
                check_closed(&voice, asked, Duration::from_millis(1000));
            }
            let mut received = Vec::new();
            let stopped = loop {
                match client.receive() {
                    Some((AUDIO, payload)) => received.push(audio(&payload).unwrap()),
                    Some((RUN_REQUEST, payload)) => break payload.is_empty(),
                    Some(other) => panic!("{other:?}"),
                    None => break false,
                }
            };
            assert!(expected(sent).starts_with(&received));
            if recovers {
                assert!(stopped);
                assert_eq!(received.len(), sent as usize);
                event(&mut client, EVENT_RUN_END);
                expect_close(&mut client);
                check_closed(&voice, asked, timing().close);
            }
        }
    }

    #[test]
    fn closing_after_a_lost_connection_is_quick() {
        let (voice, _, mut client) = ready(timing());
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        drop(client);
        let asked = Instant::now();
        voice.close();
        check_closed(&voice, asked, PROMPT);
    }

    #[test]
    fn closing_does_not_promote_the_waiting_client() {
        let (voice, addr, mut client) = ready(timing());
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        client.expect(AUDIO);
        let mut other = connect(addr);
        subscribe(&mut other, 4);
        assert!(voice.lock().waiting.is_some());
        let asked = Instant::now();
        voice.close();
        assert!(voice.lock().waiting.is_none());
        drop(client);
        check_closed(&voice, asked, PROMPT);
        thread::sleep(Duration::from_millis(50));
        assert!(!voice.status().subscribed);
    }

    #[cfg(feature = "announce")]
    mod answers {
        use super::*;
        use crate::{
            announce::{
                Player,
                tests::{
                    Brittle, Fault, Gate, Log, constant, held, logged_player, ticket, url,
                    wait_quiet,
                },
            },
            http_source::tests::Script,
            speech::{Completion, End},
        };
        use std::sync::{
            atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
            mpsc,
        };

        mod connection;
        #[cfg(feature = "simulated-peripherals")]
        mod follow_up;

        const URL: &str = "http://127.0.0.1:8123/api/tts_proxy/token.wav";

        #[derive(Default)]
        struct Fake {
            playing: AtomicBool,
            busy: AtomicBool,
            broken: AtomicBool,
            calls: Mutex<Vec<String>>,
            done: Mutex<Option<Completion>>,
            refuse: Mutex<bool>,
            silent: AtomicBool,
            ids: AtomicU64,
        }

        impl Fake {
            fn finish(&self, played: bool) {
                let end = if played { End::Played } else { End::Unheard };
                self.end(end);
            }

            fn end(&self, end: End) {
                self.done.lock().unwrap().take().unwrap().finish(end);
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

            fn answer(
                &self,
                url: &str,
                early: bool,
                order: Order,
                done: Completion,
            ) -> Result<u64, String> {
                let how = if early { "early " } else { "" };
                self.speak(&[&format!("{how}{url}")], order, done)
            }

            fn hush(&self, id: u64) {
                self.calls.lock().unwrap().push(format!("hush {id}"));
            }

            fn interrupt(&self) {
                self.calls.lock().unwrap().push("interrupt".into());
            }

            fn generation(&self) -> u64 {
                self.ids.load(Ordering::SeqCst)
            }

            fn playing(&self) -> bool {
                self.playing.load(Ordering::SeqCst)
            }

            fn quiet(&self) -> bool {
                !self.busy.load(Ordering::SeqCst)
            }

            fn audible(&self) -> bool {
                !self.silent.load(Ordering::SeqCst)
            }

            fn healthy(&self) -> bool {
                !self.broken.load(Ordering::SeqCst)
            }
        }

        fn speaking() -> (Arc<Voice>, Arc<Fake>, SocketAddr, NoiseClient) {
            speaking_with(timing())
        }

        fn speaking_with(timing: Timing) -> (Arc<Voice>, Arc<Fake>, SocketAddr, NoiseClient) {
            let (voice, addr, client) = ready(timing);
            let fake = Arc::new(Fake::default());
            assert!(voice.set_speaker(Arc::clone(&fake) as Arc<dyn Speaker>));
            assert!(!voice.set_speaker(Arc::clone(&fake) as Arc<dyn Speaker>));
            (voice, fake, addr, client)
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

        #[cfg(feature = "announce-https")]
        #[test]
        fn the_way_of_the_answers_waits_for_the_end_of_an_older_run() {
            let (voice, _fake, _, mut client) = speaking_with(brief_hold());
            let id = voice.lock().owner.as_ref().unwrap().id;
            asked(&voice, &mut client);
            sync(&mut client);
            client.send(SUBSCRIBE_REQUEST as u16, &[]);
            assert!(client.expect(RUN_REQUEST).is_empty());
            subscribe(&mut client, 4);
            assert!(!voice.settled(id));
            event(&mut client, EVENT_RUN_END);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            sync(&mut client);
            assert!(voice.settled(id));
        }

        #[cfg(feature = "announce-https")]
        #[test]
        fn the_way_of_the_answers_changes_only_when_nothing_is_going_on() {
            let (voice, fake, addr, mut client) = speaking();
            let id = voice.lock().owner.as_ref().unwrap().id;
            assert!(voice.settled(id));
            assert!(!voice.settled(id + 1));

            for flag in [&fake.playing, &fake.busy] {
                flag.store(true, Ordering::SeqCst);
                assert!(!voice.settled(id));
                flag.store(false, Ordering::SeqCst);
                assert!(voice.settled(id));
            }

            asked(&voice, &mut client);
            assert!(!voice.settled(id), "a run");
            tts_end(&mut client, "url", URL.as_bytes());
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            assert!(!voice.settled(id), "an answer that still sounds");
            fake.finish(true);
            client.expect(RESPONSE_FINISHED);
            sync(&mut client);
            assert!(voice.settled(id));

            let mut second = connect(addr);
            subscribe(&mut second, 4);
            assert!(!voice.settled(id), "a second client that waits");
            drop(second);
            crate::timers::tests::wait("the second client gone", || voice.settled(id));

            let (timers, _) = timed(&voice);
            timer_event(&mut client, 0, "a", 1);
            assert!(voice.settled(id), "a timer that only counts down");
            crate::timers::tests::wait("the end", || timers.describe().contains("1 ringing"));
            assert!(!voice.settled(id), "a timer that rings");
            assert_eq!(command(&voice, "dismiss"), Ok(()));
            crate::timers::tests::wait("quiet again", || voice.settled(id));

            asked(&voice, &mut client);
            client.send(SUBSCRIBE_REQUEST as u16, &[]);
            sync(&mut client);
            assert!(!voice.settled(id), "a run that is held");

            let direct = Voice::synthetic();
            let link = direct.attach().unwrap();
            let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
            link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
            direct.set_mute(Mute::Off);
            assert!(direct.settled(link.id));
            direct.lock().arm_after_announcement();
            assert!(direct.lock().follow.armed.is_some());
            assert!(!direct.settled(link.id), "an armed follow-up");
            direct.lock().disarm("the test is over");
            assert!(direct.settled(link.id));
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
        fn an_answer_goes_on_through_a_new_subscription() {
            for ended_while_away in [false, true] {
                let (voice, fake, _, mut client) = speaking();
                asked(&voice, &mut client);
                tts_end(&mut client, "url", URL.as_bytes());
                wait_phase(&voice, "awaiting the end");
                sync(&mut client);
                assert_eq!(fake.calls(), ["interrupt", URL]);
                client.send(SUBSCRIBE_REQUEST as u16, &[]);
                if ended_while_away {
                    fake.finish(true);
                    event(&mut client, EVENT_RUN_END);
                }
                expect_silence(&mut client);
                assert!(fake.calls().is_empty());
                let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
                client.send(SUBSCRIBE_REQUEST as u16, &request);
                if !ended_while_away {
                    event(&mut client, EVENT_RUN_END);
                    fake.finish(true);
                }
                assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                expect_silence(&mut client);
            }
        }

        #[test]
        fn an_announcement_to_a_held_client_is_reported_not_played() {
            let (voice, fake, _, mut client) = speaking();
            asked(&voice, &mut client);
            wait_phase(&voice, "awaiting the end");
            sync(&mut client);
            fake.calls();
            client.send(SUBSCRIBE_REQUEST as u16, &[]);
            announce(&mut client, URL, "", false);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            assert!(fake.calls().is_empty());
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
            assert_eq!(client.expect(RUN_REQUEST), run_request(None));
            tts_end(&mut client, "url", URL.as_bytes());
            expect_silence(&mut client);
            assert_eq!(fake.calls(), ["interrupt"]);
        }

        const OTHER_URL: &str = "http://127.0.0.1:8123/api/tts_proxy/other.wav";
        const EARLY: &str = "early http://127.0.0.1:8123/api/tts_proxy/token.wav";

        fn said(client: &mut NoiseClient, kind: u64, name: &str, value: &[u8]) {
            let data = Message::default().string(1, name).bytes(2, value);
            let event = Message::default()
                .uint(1, kind)
                .bytes(2, &data.into_bytes());
            client.send(EVENT_RESPONSE as u16, &event.into_bytes());
        }

        fn run_started(client: &mut NoiseClient, url: &str) {
            said(client, EVENT_RUN_START, "url", url.as_bytes());
        }

        fn progress(client: &mut NoiseClient, flag: &[u8]) {
            said(client, EVENT_INTENT_PROGRESS, "tts_start_streaming", flag);
        }

        fn listening(voice: &Voice, client: &mut NoiseClient) {
            voice.start(1).unwrap();
            accept(client);
            client.expect(AUDIO);
            client.expect(AUDIO);
        }

        fn streaming_answer(voice: &Voice, fake: &Fake, client: &mut NoiseClient) {
            fake.calls();
            listening(voice, client);
            run_started(client, URL);
            progress(client, b"1");
            sync(client);
            assert_eq!(fake.calls(), ["interrupt", EARLY]);
            assert_eq!(voice.status().phase, "awaiting the end");
        }

        fn full_answer(client: &mut NoiseClient, url: &str) {
            event(client, EVENT_TTS_START);
            tts_end(client, "url", url.as_bytes());
            event(client, EVENT_RUN_END);
        }

        fn stopped(voice: &Voice, client: &mut NoiseClient) {
            assert!(client.expect(RUN_REQUEST).is_empty());
            event(client, EVENT_RUN_END);
            wait_phase(voice, "idle");
        }

        fn brisk(end: u64, early: u64) -> (Arc<Voice>, Arc<Fake>, NoiseClient) {
            let (voice, _, client) = ready(Timing {
                end: Duration::from_millis(end),
                early: Duration::from_millis(early),
                ..timing()
            });
            let fake = Arc::new(Fake::default());
            assert!(voice.set_speaker(Arc::clone(&fake) as Arc<dyn Speaker>));
            (voice, fake, client)
        }

        #[test]
        fn an_early_answer_starts_once_and_is_reported_once() {
            let (voice, fake, _, mut client) = speaking();
            for (spoken, ends_first) in [(false, false), (false, true), (true, false), (true, true)]
            {
                streaming_answer(&voice, &fake, &mut client);
                progress(&mut client, b"1");
                run_started(&mut client, OTHER_URL);
                progress(&mut client, b"1");
                if ends_first {
                    fake.finish(true);
                }
                expect_silence(&mut client);
                if spoken {
                    full_answer(&mut client, OTHER_URL);
                    progress(&mut client, b"1");
                } else {
                    event(&mut client, EVENT_RUN_END);
                }
                wait_phase(&voice, "idle");
                if !ends_first {
                    expect_silence(&mut client);
                    fake.finish(true);
                }
                assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                expect_silence(&mut client);
                assert!(fake.calls().is_empty());
            }
        }

        #[test]
        fn progress_without_the_flag_changes_nothing() {
            let (voice, fake, _, mut client) = speaking();
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            client.expect(AUDIO);
            run_started(&mut client, URL);
            progress(&mut client, b"0");
            progress(&mut client, b"");
            progress(&mut client, b"10");
            said(&mut client, EVENT_INTENT_PROGRESS, "chat_log_delta", b"1");
            event(&mut client, EVENT_INTENT_PROGRESS);
            let sent = voice.status().sent;
            while voice.status().sent < sent + 20 {
                client.expect(AUDIO);
            }
            assert_eq!(voice.status().phase, "streaming");
            assert_eq!(fake.calls(), ["interrupt"]);
            voice.stop();
        }

        #[test]
        fn progress_without_an_address_waits_for_the_end_of_the_answer() {
            let (voice, fake, _, mut client) = speaking();
            let long = format!("http://127.0.0.1:8123/{}", "a".repeat(MAX_URL_BYTES));
            for first in [None, Some(&b""[..]), Some(b"\xFF"), Some(long.as_bytes())] {
                fake.calls();
                listening(&voice, &mut client);
                if let Some(first) = first {
                    said(&mut client, EVENT_RUN_START, "url", first);
                    run_started(&mut client, URL);
                }
                progress(&mut client, b"1");
                progress(&mut client, b"1");
                expect_silence(&mut client);
                assert_eq!(voice.status().phase, "awaiting the end");
                assert_eq!(fake.calls(), ["interrupt"]);
                full_answer(&mut client, URL);
                wait_phase(&voice, "idle");
                assert_eq!(fake.calls(), [URL]);
                fake.finish(true);
                assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                expect_silence(&mut client);
            }
        }

        #[test]
        fn a_refused_early_answer_is_played_from_its_end() {
            let (voice, fake, _, mut client) = speaking();
            *fake.refuse.lock().unwrap() = true;
            streaming_answer(&voice, &fake, &mut client);
            progress(&mut client, b"1");
            expect_silence(&mut client);
            assert!(fake.calls().is_empty());
            *fake.refuse.lock().unwrap() = false;
            full_answer(&mut client, URL);
            wait_phase(&voice, "idle");
            assert_eq!(fake.calls(), [URL]);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn media_stop_prevents_a_retry_after_an_unheard_answer() {
            use crate::http_source::tests::{origin, serve};
            use crate::output::{Output, Playback};

            for timers in [true, false] {
                let failed = serve(drop);
                let fallback = crate::announce::tests::wav(constant(10_000, 4800));
                let (voice, _, mut client) = ready(timing());
                let player = crate::player_with_sink(
                    vec![origin(failed.addr), origin(fallback.addr)],
                    Vec::new(),
                    Box::new(crate::announce::SoftwareSink::new(Duration::ZERO)),
                    Arc::new(Output::default()),
                    Some(Arc::clone(&voice)),
                    false,
                )
                .unwrap();
                if timers {
                    crate::keep_timers("memory", &voice, Some(Arc::clone(&player))).unwrap();
                }
                listening(&voice, &mut client);
                run_started(&mut client, &url(failed.addr));
                progress(&mut client, b"1");
                sync(&mut client);
                wait_quiet(&player);
                assert_eq!(
                    voice.lock().speech.as_ref().unwrap().ticket.end(),
                    Some(End::Unheard)
                );
                let generation = player.generation();
                player.stop();
                full_answer(&mut client, &url(fallback.addr));
                assert!(client.expect(RESPONSE_FINISHED).is_empty());
                assert_eq!(player.generation(), generation);
                expect_silence(&mut client);
            }
        }

        #[test]
        fn mute_keeps_the_input_closed_during_a_retry_after_an_unheard_answer() {
            let mut c = counted(timing(), true);
            streaming_answer(&c.voice, &c.fake, &mut c.client);
            c.fake.end(End::Unheard);
            let sent = c.voice.status().sent;
            c.voice.set_mute(Mute::On);
            assert_eq!(c.voice.status().phase, "awaiting the end");
            assert!(!c.voice.input_open());
            c.quiet_for_a_while_with(1);
            full_answer(&mut c.client, URL);
            wait_phase(&c.voice, "idle");
            assert_eq!(c.fake.calls(), [URL]);
            c.quiet_for_a_while_with(1);
            c.fake.finish(true);
            assert_eq!(c.client.expect(RESPONSE_FINISHED), [8, 1]);
            assert_eq!(c.voice.start(1), Err(Refused::Muted));
            c.quiet_for_a_while_with(1);
            assert_eq!(c.voice.status().sent, sent);
        }

        #[test]
        fn an_early_answer_without_sound_is_played_from_its_end() {
            let (voice, fake, _, mut client) = speaking();
            for played in [true, false] {
                streaming_answer(&voice, &fake, &mut client);
                fake.end(End::Unheard);
                expect_silence(&mut client);
                assert_eq!(voice.status().phase, "awaiting the end");
                full_answer(&mut client, URL);
                wait_phase(&voice, "idle");
                assert_eq!(fake.calls(), [URL]);
                expect_silence(&mut client);
                fake.finish(played);
                assert_eq!(client.expect(RESPONSE_FINISHED).is_empty(), !played);
                expect_silence(&mut client);
            }
            for ends_first in [true, false] {
                streaming_answer(&voice, &fake, &mut client);
                event(&mut client, EVENT_TTS_START);
                tts_end(&mut client, "url", OTHER_URL.as_bytes());
                sync(&mut client);
                assert!(fake.calls().is_empty());
                if ends_first {
                    event(&mut client, EVENT_RUN_END);
                    wait_phase(&voice, "idle");
                }
                fake.end(End::Unheard);
                expect_silence(&mut client);
                assert_eq!(fake.calls(), [OTHER_URL]);
                if !ends_first {
                    event(&mut client, EVENT_RUN_END);
                    expect_silence(&mut client);
                }
                fake.finish(ends_first);
                assert_eq!(client.expect(RESPONSE_FINISHED).is_empty(), !ends_first);
                expect_silence(&mut client);
                assert!(fake.calls().is_empty());
            }
            for (ends_first, hushed) in [(false, "hush 8"), (true, "hush 9")] {
                streaming_answer(&voice, &fake, &mut client);
                event(&mut client, EVENT_TTS_START);
                tts_end(&mut client, "url", URL.as_bytes());
                if ends_first {
                    event(&mut client, EVENT_RUN_END);
                    wait_phase(&voice, "idle");
                }
                sync(&mut client);
                voice.stop();
                fake.end(End::Unheard);
                if !ends_first {
                    stopped(&voice, &mut client);
                }
                assert!(client.expect(RESPONSE_FINISHED).is_empty());
                assert_eq!(fake.calls(), [hushed]);
            }
            streaming_answer(&voice, &fake, &mut client);
            fake.end(End::Unheard);
            event(&mut client, EVENT_RUN_END);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            assert!(fake.calls().is_empty());
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn an_early_answer_that_breaks_off_stops_the_run() {
            let (voice, fake, _, mut client) = speaking();
            streaming_answer(&voice, &fake, &mut client);
            fake.end(End::Broken);
            assert!(client.expect(RUN_REQUEST).is_empty());
            full_answer(&mut client, URL);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
            assert!(fake.calls().is_empty());
            streaming_answer(&voice, &fake, &mut client);
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            fake.end(End::Broken);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            expect_silence(&mut client);
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn an_error_or_a_stop_ends_an_early_answer_at_once() {
            let (voice, fake, _, mut client) = speaking();
            for error in [true, false] {
                streaming_answer(&voice, &fake, &mut client);
                if error {
                    event(&mut client, EVENT_ERROR);
                } else {
                    voice.stop();
                }
                assert!(client.expect(RUN_REQUEST).is_empty());
                let calls = fake.calls();
                assert!(
                    calls.len() == 1 && calls[0].starts_with("hush "),
                    "{calls:?}"
                );
                progress(&mut client, b"1");
                full_answer(&mut client, URL);
                wait_phase(&voice, "idle");
                expect_silence(&mut client);
                assert!(fake.calls().is_empty());
                fake.end(End::Broken);
                assert!(client.expect(RESPONSE_FINISHED).is_empty());
                expect_silence(&mut client);
            }
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn a_mute_lets_an_early_answer_finish_and_keeps_the_microphone_closed() {
            let (voice, fake, _, mut client) = speaking();
            for ends_first in [true, false] {
                streaming_answer(&voice, &fake, &mut client);
                voice.set_mute(Mute::On);
                expect_silence(&mut client);
                assert_eq!(voice.status().phase, "awaiting the end");
                if ends_first {
                    fake.finish(true);
                }
                full_answer(&mut client, URL);
                wait_phase(&voice, "idle");
                if !ends_first {
                    fake.finish(true);
                }
                assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                assert!(matches!(voice.start(1), Err(Refused::Muted)));
                expect_silence(&mut client);
                assert!(fake.calls().is_empty());
                voice.set_mute(Mute::Off);
            }
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn a_client_that_takes_its_answer_back_ends_an_early_answer() {
            let (voice, fake, _, mut client) = speaking();
            streaming_answer(&voice, &fake, &mut client);
            client.send(
                RUN_RESPONSE as u16,
                &Message::default().bool(2, true).into_bytes(),
            );
            stopped(&voice, &mut client);
            assert_eq!(fake.calls(), ["hush 0"]);
            fake.end(End::Broken);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn an_announcement_takes_the_place_of_an_early_answer() {
            let (voice, fake, _, mut client) = speaking();
            streaming_answer(&voice, &fake, &mut client);
            let replaced = fake.done.lock().unwrap().take().unwrap();
            announce(&mut client, OTHER_URL, "", false);
            assert!(client.expect(RUN_REQUEST).is_empty());
            replaced.finish(End::Broken);
            full_answer(&mut client, URL);
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
            assert_eq!(fake.calls(), [OTHER_URL]);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn an_early_answer_has_its_limit_also_after_the_end_of_the_run() {
            let (voice, fake, mut client) = brisk(5_000, 500);
            streaming_answer(&voice, &fake, &mut client);
            let started = Instant::now();
            full_answer(&mut client, URL);
            wait_phase(&voice, "idle");
            sync(&mut client);
            assert!(fake.calls().is_empty());
            let deadline = started + Duration::from_secs(5);
            let calls = loop {
                let calls = fake.calls();
                if !calls.is_empty() {
                    break calls;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(calls, ["hush 0"]);
            assert!(started.elapsed() >= Duration::from_millis(400));
            fake.end(End::Broken);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            expect_silence(&mut client);
            assert!(fake.calls().is_empty());
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn a_lost_client_ends_an_early_answer() {
            let (voice, fake, addr, mut client) = speaking();
            streaming_answer(&voice, &fake, &mut client);
            drop(client);
            let deadline = Instant::now() + Duration::from_secs(5);
            while voice.status().subscribed {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(fake.calls(), ["hush 0"]);
            fake.end(End::Broken);
            let mut client = connect(addr);
            subscribe(&mut client, 4);
            expect_silence(&mut client);
            finish_lost_run(&voice, &mut client);
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn progress_outside_an_accepted_running_run_starts_nothing() {
            let (voice, fake, addr, mut client) = speaking();
            progress(&mut client, b"1");
            voice.start(1).unwrap();
            assert_eq!(client.expect(RUN_REQUEST), run_request(None));
            run_started(&mut client, URL);
            progress(&mut client, b"1");
            sync(&mut client);
            assert_eq!(fake.calls(), ["interrupt"]);
            voice.stop();
            assert!(client.expect(RUN_REQUEST).is_empty());
            client.send(RUN_RESPONSE as u16, &[]);
            assert!(client.expect(RUN_REQUEST).is_empty());
            progress(&mut client, b"1");
            event(&mut client, EVENT_RUN_END);
            progress(&mut client, b"1");
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
            assert!(fake.calls().is_empty());

            listening(&voice, &mut client);
            run_started(&mut client, URL);
            sync(&mut client);
            let mut other = connect(addr);
            subscribe(&mut other, 4);
            progress(&mut other, b"1");
            sync(&mut other);
            sync(&mut client);
            assert_eq!(fake.calls(), ["interrupt"]);
            event(&mut client, EVENT_TTS_START);
            tts_end(&mut client, "url", URL.as_bytes());
            progress(&mut client, b"1");
            sync(&mut client);
            assert_eq!(fake.calls(), [URL]);
            fake.finish(true);
            event(&mut client, EVENT_RUN_END);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
        }

        #[test]
        fn an_early_answer_gets_its_own_time_for_the_end_of_the_run() {
            let (voice, fake, mut client) = brisk(150, 700);
            streaming_answer(&voice, &fake, &mut client);
            let started = Instant::now();
            thread::sleep(Duration::from_millis(350));
            sync(&mut client);
            assert_eq!(voice.status().phase, "awaiting the end");
            assert!(client.expect(RUN_REQUEST).is_empty());
            assert!(started.elapsed() >= Duration::from_millis(600));
            assert!(started.elapsed() < Duration::from_secs(3));
            assert_eq!(fake.calls(), ["hush 0"]);
            event(&mut client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            fake.end(End::Broken);
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn the_usual_time_for_the_end_begins_when_an_early_answer_is_over() {
            let (voice, fake, mut client) = brisk(400, 20_000);
            streaming_answer(&voice, &fake, &mut client);
            thread::sleep(Duration::from_millis(500));
            let over = Instant::now();
            fake.finish(true);
            stopped(&voice, &mut client);
            assert!(over.elapsed() >= Duration::from_millis(350));
            assert!(over.elapsed() < Duration::from_secs(3));
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            assert!(fake.calls().is_empty());

            let (voice, fake, mut client) = brisk(5_000, 600);
            streaming_answer(&voice, &fake, &mut client);
            let started = Instant::now();
            thread::sleep(Duration::from_millis(300));
            fake.finish(true);
            stopped(&voice, &mut client);
            assert!(started.elapsed() < Duration::from_secs(3));
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            assert!(fake.calls().is_empty());
        }

        #[cfg(any(
            feature = "simulated-peripherals",
            all(feature = "panel-ring", opendot_ul9)
        ))]
        #[test]
        fn an_early_answer_shows_as_an_answer_until_it_is_over() {
            let (voice, fake, _, mut client) = speaking();
            let shown = || {
                let status = voice.status();
                (status.answering, status.responding)
            };
            for end in [End::Played, End::Unheard] {
                streaming_answer(&voice, &fake, &mut client);
                assert_eq!(shown(), (true, true));
                fake.end(end);
                sync(&mut client);
                let over = end == End::Played;
                assert_eq!(shown(), (over, !over));
                event(&mut client, EVENT_RUN_END);
                client.expect(RESPONSE_FINISHED);
                assert_eq!(shown(), (false, false));
            }
        }

        struct Watched(Synthetic, Arc<AtomicBool>);

        impl AudioSource for Watched {
            fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
                self.0.read(frame)
            }

            fn capture(&self) -> Capture {
                self.0.capture()
            }

            #[cfg(any(
                feature = "simulated-peripherals",
                all(feature = "panel-ring", opendot_ul9)
            ))]
            fn discard(&mut self) {
                self.0.discard();
            }
        }

        impl Drop for Watched {
            fn drop(&mut self) {
                self.1.store(false, Ordering::SeqCst);
            }
        }

        struct Listener {
            open: Arc<AtomicBool>,
            heard_open: Mutex<Vec<bool>>,
        }

        impl Speaker for Listener {
            fn speak(&self, _: &[&str], _: Order, _: Completion) -> Result<u64, String> {
                let open = self.open.load(Ordering::SeqCst);
                self.heard_open.lock().unwrap().push(open);
                Ok(0)
            }

            fn hush(&self, _: u64) {}

            fn interrupt(&self) {}

            fn generation(&self) -> u64 {
                0
            }

            fn playing(&self) -> bool {
                false
            }

            fn quiet(&self) -> bool {
                true
            }

            fn healthy(&self) -> bool {
                true
            }
        }

        #[test]
        fn the_microphone_is_closed_before_an_early_answer_begins() {
            let open = Arc::new(AtomicBool::new(false));
            let opens = Arc::clone(&open);
            let voice = Arc::new(Voice::with_source(
                timing(),
                Box::new(move |frames| {
                    opens.store(true, Ordering::SeqCst);
                    let source = Watched(Synthetic::new(frames), Arc::clone(&opens));
                    Some(Box::new(source))
                }),
            ));
            let listener = Arc::new(Listener {
                open: Arc::clone(&open),
                heard_open: Mutex::default(),
            });
            assert!(voice.set_speaker(Arc::clone(&listener) as Arc<dyn Speaker>));
            let mut config = noise_config();
            config.voice = Some(Arc::clone(&voice));
            let mut client = connect(start(config));
            subscribe(&mut client, 4);
            voice.set_mute(Mute::Off);
            voice.start(MAX_FRAMES).unwrap();
            accept(&mut client);
            client.expect(AUDIO);
            run_started(&mut client, URL);
            assert!(open.load(Ordering::SeqCst));
            progress(&mut client, b"1");
            wait_phase(&voice, "awaiting the end");
            client.send(PING, &[]);
            while let (kind, _) = client.receive().unwrap()
                && kind != PONG
            {
                assert_eq!(kind, AUDIO);
            }
            assert_eq!(*listener.heard_open.lock().unwrap(), [false]);
            expect_silence(&mut client);
        }

        fn plays_and_reports_once(voice: &Voice, fake: &Fake, client: &mut NoiseClient) {
            fake.calls();
            answered(voice, client);
            assert_eq!(fake.calls(), ["interrupt", URL]);
            expect_silence(client);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            expect_silence(client);
            assert!(fake.calls().is_empty());
        }

        fn cancelled(voice: &Voice, client: &mut NoiseClient, speaking: bool) {
            voice.start(MAX_FRAMES).unwrap();
            accept(client);
            client.expect(AUDIO);
            if speaking {
                event(client, EVENT_TTS_START);
                wait_phase(voice, "awaiting the end");
            }
            voice.stop();
            while let (kind, payload) = client.receive().unwrap()
                && kind != RUN_REQUEST
            {
                assert_eq!(kind, AUDIO);
                assert!(audio(&payload).is_some());
            }
            event(client, EVENT_RUN_END);
            if speaking {
                assert!(client.expect(RESPONSE_FINISHED).is_empty());
            }
            wait_phase(voice, "idle");
        }

        #[test]
        fn a_late_answer_of_a_cancelled_run_neither_cuts_nor_answers_the_next_one() {
            const FRAMES: u32 = 100;
            let (voice, fake, _, mut client) = speaking();
            for speaking in [false, true] {
                cancelled(&voice, &mut client, speaking);
                fake.calls();
                voice.start(FRAMES).unwrap();
                accept(&mut client);
                let mut received = vec![audio(&client.expect(AUDIO)).unwrap()];
                tts_end(&mut client, "url", OTHER_URL.as_bytes());
                while let Some(frame) = audio(&client.expect(AUDIO)) {
                    received.push(frame);
                }
                assert_eq!(received, expected(FRAMES));
                tts_end(&mut client, "url", OTHER_URL.as_bytes());
                sync(&mut client);
                assert_eq!(voice.status().phase, "awaiting the end");
                assert_eq!(fake.calls(), ["interrupt"]);
                event(&mut client, EVENT_TTS_START);
                tts_end(&mut client, "url", URL.as_bytes());
                event(&mut client, EVENT_RUN_END);
                wait_phase(&voice, "idle");
                assert_eq!(fake.calls(), [URL]);
                expect_silence(&mut client);
                fake.finish(true);
                assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                expect_silence(&mut client);
            }
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn an_answer_without_a_start_is_neither_played_nor_reported() {
            let (voice, fake, _, mut client) = speaking();
            for heard in [false, true] {
                fake.calls();
                voice.start(if heard { MAX_FRAMES } else { 1 }).unwrap();
                accept(&mut client);
                client.expect(AUDIO);
                if heard {
                    event(&mut client, EVENT_STT_END);
                    wait_phase(&voice, "awaiting the end");
                    client.send(PING, &[]);
                    while let (kind, _) = client.receive().unwrap()
                        && kind != PONG
                    {
                        assert_eq!(kind, AUDIO);
                    }
                } else {
                    assert_eq!(client.expect(AUDIO), [0x10, 1]);
                }
                tts_end(&mut client, "url", URL.as_bytes());
                sync(&mut client);
                assert_eq!(voice.status().phase, "awaiting the end");
                assert_eq!(fake.calls(), ["interrupt"]);
                event(&mut client, EVENT_RUN_END);
                wait_phase(&voice, "idle");
                expect_silence(&mut client);
            }
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn a_repeated_answer_does_not_replace_the_first_one() {
            let (voice, fake, _, mut client) = speaking();
            for finished in [false, true] {
                asked(&voice, &mut client);
                tts_end(&mut client, "url", URL.as_bytes());
                sync(&mut client);
                assert_eq!(fake.calls(), ["interrupt", URL]);
                if finished {
                    fake.finish(true);
                }
                tts_end(&mut client, "url", OTHER_URL.as_bytes());
                event(&mut client, EVENT_TTS_START);
                tts_end(&mut client, "url", OTHER_URL.as_bytes());
                expect_silence(&mut client);
                assert!(fake.calls().is_empty());
                event(&mut client, EVENT_RUN_END);
                if !finished {
                    wait_phase(&voice, "idle");
                    expect_silence(&mut client);
                    fake.finish(true);
                }
                assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                expect_silence(&mut client);
                assert!(fake.calls().is_empty());
            }
            plays_and_reports_once(&voice, &fake, &mut client);
        }

        #[test]
        fn a_repeated_answer_does_not_make_up_for_a_missing_address() {
            let (voice, fake, _, mut client) = speaking();
            for (name, value) in [("text", URL.as_bytes()), ("url", b""), ("url", b"\xff")] {
                fake.calls();
                asked(&voice, &mut client);
                tts_end(&mut client, name, value);
                tts_end(&mut client, "url", OTHER_URL.as_bytes());
                event(&mut client, EVENT_TTS_START);
                tts_end(&mut client, "url", OTHER_URL.as_bytes());
                sync(&mut client);
                assert_eq!(fake.calls(), ["interrupt"]);
                event(&mut client, EVENT_RUN_END);
                assert!(client.expect(RESPONSE_FINISHED).is_empty());
                expect_silence(&mut client);
            }
            plays_and_reports_once(&voice, &fake, &mut client);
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

        fn last_report(client: &mut NoiseClient) {
            assert!(client.expect(RESPONSE_FINISHED).is_empty());
            expect_close(client);
        }

        #[test]
        fn closing_ends_the_answer_and_reports_it_once() {
            let (voice, fake, _, mut client) = speaking();
            answered(&voice, &mut client);
            expect_silence(&mut client);
            fake.calls();
            let asked = Instant::now();
            voice.close();
            assert_eq!(fake.calls(), ["hush 0"]);
            fake.finish(false);
            last_report(&mut client);
            check_closed(&voice, asked, PROMPT);
        }

        #[test]
        fn an_answer_that_comes_while_closing_is_not_played() {
            let (voice, fake, _, mut client) = speaking();
            asked(&voice, &mut client);
            sync(&mut client);
            fake.calls();
            let asked = Instant::now();
            voice.close();
            tts_end(&mut client, "url", URL.as_bytes());
            event(&mut client, EVENT_RUN_END);
            last_report(&mut client);
            assert!(fake.calls().is_empty());
            check_closed(&voice, asked, PROMPT);
        }

        #[test]
        fn closing_ends_the_announcement_and_refuses_the_next_one() {
            let (voice, fake, _, mut client) = speaking();
            announce(&mut client, URL, "", false);
            sync(&mut client);
            assert_eq!(fake.calls(), [URL]);
            let asked = Instant::now();
            voice.close();
            assert_eq!(fake.calls(), ["hush 0"]);
            announce(&mut client, URL, "", false);
            last_report(&mut client);
            assert!(!fake.calls().contains(&URL.into()));
            check_closed(&voice, asked, PROMPT);
        }

        #[test]
        fn the_wake_word_is_not_heard_while_something_plays_or_the_agent_stops() {
            let (voice, fake, _, mut client) = speaking();
            let heard = voice.listening().unwrap();
            fake.playing.store(true, Ordering::SeqCst);
            assert_eq!(voice.listening(), None);
            assert_eq!(voice.wake(heard, "okay nabu"), Err(Refused::Outdated));
            fake.playing.store(false, Ordering::SeqCst);
            assert_eq!(voice.listening(), Some(heard));
            announce(&mut client, URL, "", false);
            sync(&mut client);
            assert_eq!(voice.listening(), None);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            assert_eq!(voice.wake(heard, "okay nabu"), Err(Refused::Outdated));
            let heard = voice.listening().unwrap();
            voice.close();
            assert_eq!(voice.listening(), None);
            assert!(voice.wake(heard, "okay nabu").is_err());
            assert!(!fake.calls().contains(&"interrupt".into()));
        }

        #[test]
        fn playback_between_two_hearings_makes_the_first_one_stale() {
            let (voice, fake, _, mut client) = speaking();
            let heard = voice.listening().unwrap();
            assert_eq!(voice.listening(), Some(heard));
            fake.ids.fetch_add(1, Ordering::SeqCst);
            assert!(!fake.playing.load(Ordering::SeqCst));
            assert!(fake.quiet());
            let later = voice.listening().unwrap();
            assert!(later > heard);
            assert_eq!(voice.wake(heard, "okay nabu"), Err(Refused::Outdated));
            assert_eq!(voice.status().phase, "idle");
            fake.ids.fetch_add(1, Ordering::SeqCst);
            assert_eq!(voice.wake(later, "okay nabu"), Err(Refused::Outdated));
            let current = voice.listening().unwrap();
            assert_eq!(voice.listening(), Some(current));
            announce(&mut client, URL, "", false);
            sync(&mut client);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            assert_eq!(voice.wake(current, "okay nabu"), Err(Refused::Outdated));
            let current = voice.listening().unwrap();
            assert_eq!(voice.wake(current, "okay nabu"), Ok(()));
        }

        #[test]
        fn playback_while_the_wake_word_is_decided_is_refused() {
            let (voice, fake, _, _client) = speaking();
            let heard = voice.listening().unwrap();
            fake.ids.fetch_add(1, Ordering::SeqCst);
            fake.playing.store(true, Ordering::SeqCst);
            assert_eq!(voice.wake(heard, "okay nabu"), Err(Refused::Outdated));
            fake.playing.store(false, Ordering::SeqCst);
            assert_eq!(voice.wake(heard, "okay nabu"), Err(Refused::Outdated));
            let heard = voice.listening().unwrap();
            assert_eq!(voice.wake(heard, "okay nabu"), Ok(()));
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

        fn brief_hold() -> Timing {
            Timing {
                hold: Duration::from_millis(50),
                ..timing()
            }
        }

        fn unsubscribe(client: &mut NoiseClient) {
            client.send(SUBSCRIBE_REQUEST as u16, &[]);
            sync(client);
        }

        #[test]
        fn a_sound_cut_by_a_new_subscription_is_hushed_and_reported_once() {
            for announced in [false, true] {
                let (voice, fake, _, mut client) = speaking();
                if announced {
                    announce(&mut client, URL, "", false);
                    sync(&mut client);
                } else {
                    answered(&voice, &mut client);
                }
                fake.calls();
                unsubscribe(&mut client);
                assert_eq!(fake.calls(), ["hush 0"], "{announced}");
                fake.finish(false);
                expect_silence(&mut client);
                client.send(SUBSCRIBE_REQUEST as u16, &[8, 1, 16, 1]);
                assert!(client.expect(RESPONSE_FINISHED).is_empty());
                expect_silence(&mut client);
                answered(&voice, &mut client);
                fake.finish(true);
                assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                expect_silence(&mut client);
            }
        }

        #[test]
        fn an_announcement_takes_the_report_of_an_answer_still_to_be_reported() {
            let (voice, fake, _, mut client) = speaking_with(brief_hold());
            asked(&voice, &mut client);
            sync(&mut client);
            client.send(SUBSCRIBE_REQUEST as u16, &[]);
            assert!(client.expect(RUN_REQUEST).is_empty());
            subscribe(&mut client, 1);
            assert_eq!(voice.lock().unreported.len(), 1);
            announce(&mut client, URL, "", false);
            sync(&mut client);
            assert!(voice.lock().unreported.is_empty());
            event(&mut client, EVENT_RUN_END);
            expect_silence(&mut client);
            fake.finish(true);
            assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
            expect_silence(&mut client);
        }

        #[test]
        fn an_early_answer_replaced_after_a_new_subscription_is_reported_once() {
            for announced_first in [false, true] {
                let (voice, fake, _, mut client) = speaking_with(brief_hold());
                streaming_answer(&voice, &fake, &mut client);
                if announced_first {
                    announce(&mut client, OTHER_URL, "", false);
                    assert!(client.expect(RUN_REQUEST).is_empty());
                    fake.finish(true);
                    assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                }
                client.send(SUBSCRIBE_REQUEST as u16, &[]);
                if !announced_first {
                    assert!(client.expect(RUN_REQUEST).is_empty());
                }
                subscribe(&mut client, 4);
                if !announced_first {
                    announce(&mut client, "", "", false);
                    assert!(client.expect(RESPONSE_FINISHED).is_empty());
                }
                event(&mut client, EVENT_TTS_START);
                expect_silence(&mut client);
                assert!(voice.lock().unreported.is_empty(), "{announced_first}");
                event(&mut client, EVENT_RUN_END);
                expect_silence(&mut client);
            }
        }

        #[test]
        fn an_announcement_leaves_the_report_of_another_connection() {
            let (voice, _fake, addr, mut client) = speaking_with(brief_hold());
            asked(&voice, &mut client);
            sync(&mut client);
            client.send(SUBSCRIBE_REQUEST as u16, &[]);
            assert!(client.expect(RUN_REQUEST).is_empty());
            let left = voice.lock().unreported.clone();
            assert_eq!(left.len(), 1);
            let mut other = connect(addr);
            subscribe(&mut other, 1);
            announce(&mut other, "", "", false);
            assert!(other.expect(RESPONSE_FINISHED).is_empty());
            assert_eq!(voice.lock().unreported, left);
        }

        #[test]
        fn a_repeated_late_start_does_not_bring_a_replaced_report_back() {
            for still_playing in [false, true] {
                let (voice, fake, _, mut client) = speaking_with(brief_hold());
                asked(&voice, &mut client);
                sync(&mut client);
                client.send(SUBSCRIBE_REQUEST as u16, &[]);
                assert!(client.expect(RUN_REQUEST).is_empty());
                subscribe(&mut client, 1);
                assert_eq!(voice.lock().unreported.len(), 1);
                if still_playing {
                    announce(&mut client, URL, "", false);
                    sync(&mut client);
                } else {
                    announce(&mut client, "", "", false);
                    assert!(client.expect(RESPONSE_FINISHED).is_empty());
                }
                for _ in 0..2 {
                    event(&mut client, EVENT_TTS_START);
                    expect_silence(&mut client);
                    assert!(voice.lock().unreported.is_empty(), "{still_playing}");
                }
                tts_end(&mut client, "url", URL.as_bytes());
                event(&mut client, EVENT_RUN_END);
                expect_silence(&mut client);
                if still_playing {
                    fake.finish(true);
                    assert_eq!(client.expect(RESPONSE_FINISHED), [8, 1]);
                    expect_silence(&mut client);
                }
            }
        }

        #[test]
        fn an_announcement_takes_the_report_of_the_answer_it_replaces() {
            let (voice, fake, _, mut client) = speaking();
            answered(&voice, &mut client);
            let answer = fake.done.lock().unwrap().take().unwrap();
            announce(&mut client, URL, "", false);
            sync(&mut client);
            answer.finish(End::Unheard);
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
            assert!(!voice.input_open());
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

        struct Counted {
            voice: Arc<Voice>,
            fake: Arc<Fake>,
            opened: Arc<AtomicUsize>,
            client: NoiseClient,
        }

        impl Counted {
            fn opened(&self) -> usize {
                self.opened.load(Ordering::SeqCst)
            }

            fn quiet_for_a_while(&mut self) {
                self.quiet_for_a_while_with(0);
            }

            fn quiet_for_a_while_with(&mut self, opened: usize) {
                expect_silence(&mut self.client);
                assert_eq!(self.opened(), opened);
                assert!(self.voice.lock().source.is_none());
            }

            fn ends_idle_without_a_source(&mut self) {
                wait_phase(&self.voice, "idle");
                self.fake.busy.store(false, Ordering::SeqCst);
                self.quiet_for_a_while();
                assert!(!self.voice.input_open());
                assert_eq!(self.voice.status().sent, 0);
            }
        }

        fn counting(
            timing: Timing,
            open: bool,
            speaker: Arc<dyn Speaker>,
        ) -> (Arc<Voice>, Arc<AtomicUsize>, NoiseClient) {
            let opened = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&opened);
            let voice = Arc::new(Voice::with_source(
                timing,
                Box::new(move |frames| {
                    count.fetch_add(1, Ordering::SeqCst);
                    open.then(|| Box::new(Synthetic::new(frames)) as Box<dyn AudioSource>)
                }),
            ));
            let mut config = noise_config();
            config.voice = Some(Arc::clone(&voice));
            let addr = start(config);
            let mut client = connect(addr);
            subscribe(&mut client, 4);
            voice.set_mute(Mute::Off);
            assert!(voice.set_speaker(speaker));
            (voice, opened, client)
        }

        fn counted(timing: Timing, open: bool) -> Counted {
            let fake = Arc::new(Fake::default());
            let (voice, opened, client) = counting(timing, open, Arc::clone(&fake) as _);
            Counted {
                voice,
                fake,
                opened,
                client,
            }
        }

        fn busy(timing: Timing) -> Counted {
            let counted = counted(timing, true);
            counted.fake.busy.store(true, Ordering::SeqCst);
            counted.voice.start(1).unwrap();
            counted
        }

        #[test]
        fn a_start_waits_for_every_playback_worker_before_it_opens_the_input() {
            let mut c = busy(timing());
            assert_eq!(c.fake.calls(), ["interrupt"]);
            assert_eq!(c.voice.status().phase, "starting");
            assert_eq!(c.voice.status().run, 1);
            assert!(c.voice.input_open());
            assert_eq!(c.voice.start(1), Err(Refused::Busy));
            c.quiet_for_a_while();
            assert_eq!(c.voice.status().phase, "starting");
            c.fake.busy.store(false, Ordering::SeqCst);
            accept(&mut c.client);
            assert_eq!(c.opened(), 1);
            assert_eq!(audio(&c.client.expect(AUDIO)).unwrap(), expected(1)[0]);
            assert_eq!(c.client.expect(AUDIO), [0x10, 1]);
            assert_eq!(c.fake.calls(), Vec::<String>::new());
            event(&mut c.client, EVENT_RUN_END);
            wait_phase(&c.voice, "idle");
        }

        #[test]
        fn a_start_that_waits_after_a_checked_run_takes_nothing_of_it() {
            let mut c = counted(timing(), true);
            c.voice.offer_wake_word(WakeWord {
                id: "okay_nabu",
                phrase: "Okay Nabu",
                history: 1024,
                light: false,
            });
            subscribe(&mut c.client, 1 | 8);
            let attention = c.voice.attention().unwrap();
            c.voice
                .wake_with(attention.epoch, "Okay Nabu", None, || {
                    Some(Opening {
                        source: Box::new(Synthetic::new(9)),
                        audio: WakeAudio {
                            bytes: 9216,
                            probability: 250,
                            cutoff: 247,
                        },
                    })
                })
                .unwrap();
            c.client.expect(RUN_REQUEST);
            c.client.send(RUN_RESPONSE as u16, &[]);
            c.client.expect(AUDIO);
            c.voice.lock().lead = 9;
            event(&mut c.client, EVENT_WAKE_WORD_END);
            c.client.send(PING, &[]);
            while c.client.receive().unwrap().0 != PONG {}
            assert!(c.voice.lock().accepted);
            event(&mut c.client, EVENT_RUN_END);
            wait_phase(&c.voice, "idle");
            c.fake.busy.store(true, Ordering::SeqCst);
            c.voice.start(1).unwrap();
            let inner = c.voice.lock();
            assert!(matches!(inner.phase, Phase::Quieting { .. }));
            assert!(inner.audio.is_none() && inner.verdict.is_none() && !inner.accepted);
            assert_eq!((inner.lead, inner.sent), (0, 0));
            drop(inner);
            c.fake.busy.store(false, Ordering::SeqCst);
            loop {
                let (kind, payload) = c.client.receive().unwrap();
                if kind == RUN_REQUEST {
                    assert_eq!(payload, run_request(None));
                    break;
                }
                assert_eq!(kind, AUDIO);
            }
        }

        #[test]
        fn a_start_without_playback_opens_the_input_at_once() {
            let mut c = counted(timing(), true);
            c.voice.start(1).unwrap();
            assert_eq!(c.opened(), 1);
            assert_eq!(c.fake.calls(), ["interrupt"]);
            accept(&mut c.client);
            assert_eq!(audio(&c.client.expect(AUDIO)).unwrap(), expected(1)[0]);
        }

        #[test]
        fn a_manual_start_is_refused_while_the_output_is_unhealthy() {
            let mut c = counted(timing(), true);
            c.fake.broken.store(true, Ordering::SeqCst);
            for _ in 0..2 {
                assert_eq!(c.voice.start(1), Err(Refused::OutputFailed));
                assert_eq!(c.voice.start(MAX_FRAMES), Err(Refused::OutputFailed));
            }
            c.fake.busy.store(true, Ordering::SeqCst);
            assert_eq!(c.voice.start(1), Err(Refused::OutputFailed));
            c.fake.busy.store(false, Ordering::SeqCst);
            assert!(c.fake.calls().is_empty());
            assert_eq!(c.voice.status().run, 0);
            assert_eq!(c.voice.status().phase, "idle");
            c.quiet_for_a_while();
            assert!(!c.voice.input_open());
            c.fake.broken.store(false, Ordering::SeqCst);
            c.voice.start(1).unwrap();
            assert_eq!(c.opened(), 1);
            accept(&mut c.client);
            assert_eq!(audio(&c.client.expect(AUDIO)).unwrap(), expected(1)[0]);
        }

        #[test]
        fn a_waiting_start_settles_at_once_when_the_output_fails() {
            let mut c = busy(timing());
            assert_eq!(c.voice.status().phase, "starting");
            assert!(c.voice.input_open());
            let failed = Instant::now();
            c.fake.broken.store(true, Ordering::SeqCst);
            wait_phase(&c.voice, "idle");
            assert!(failed.elapsed() < Duration::from_secs(1));
            assert!(!c.voice.input_open());
            c.ends_idle_without_a_source();
            assert_eq!(c.voice.start(1), Err(Refused::OutputFailed));
            assert_eq!(c.opened(), 0);
        }

        #[test]
        fn a_waiting_start_does_not_open_the_input_when_the_output_fails_as_the_playback_ends() {
            let mut c = busy(timing());
            assert_eq!(c.voice.status().phase, "starting");
            c.fake.broken.store(true, Ordering::SeqCst);
            c.fake.busy.store(false, Ordering::SeqCst);
            c.ends_idle_without_a_source();
            assert_eq!(c.voice.status().run, 1);
            assert_eq!(c.voice.start(1), Err(Refused::OutputFailed));
            assert_eq!(c.opened(), 0);
            expect_silence(&mut c.client);
        }

        #[test]
        fn a_waiting_start_with_a_working_output_still_opens_the_input() {
            let mut c = busy(timing());
            thread::sleep(Duration::from_millis(50));
            assert_eq!(c.voice.status().phase, "starting");
            assert_eq!(c.opened(), 0);
            c.fake.busy.store(false, Ordering::SeqCst);
            accept(&mut c.client);
            assert_eq!(c.opened(), 1);
            assert_eq!(audio(&c.client.expect(AUDIO)).unwrap(), expected(1)[0]);
        }

        #[test]
        fn an_unhealthy_output_invalidates_what_the_wake_word_heard() {
            let (voice, fake, _, _client) = speaking();
            let heard = voice.listening().unwrap();
            fake.broken.store(true, Ordering::SeqCst);
            assert_eq!(voice.listening(), None);
            assert_eq!(voice.wake(heard, "okay nabu"), Err(Refused::Outdated));
            assert_eq!(voice.status().phase, "idle");
            assert_eq!(voice.status().run, 0);
            assert!(!fake.calls().contains(&"interrupt".into()));
            fake.broken.store(false, Ordering::SeqCst);
            assert_eq!(voice.listening(), Some(heard));
            assert_eq!(voice.wake(heard, "okay nabu"), Ok(()));
            assert_eq!(voice.status().run, 1);
        }

        #[test]
        fn a_working_output_leaves_the_manual_start_and_the_wake_word_alone() {
            let (voice, fake, _, mut client) = speaking();
            let heard = voice.listening().unwrap();
            assert!(fake.healthy());
            assert_eq!(voice.start(1), Ok(()));
            accept(&mut client);
            assert_eq!(audio(&client.expect(AUDIO)).unwrap(), expected(1)[0]);
            assert!(voice.wake(heard, "okay nabu").is_err());
        }

        struct Interrupted {
            voice: Arc<Voice>,
            player: Arc<Player>,
            opened: Arc<AtomicUsize>,
            client: NoiseClient,
            log: Arc<Log>,
            gate: Arc<Gate>,
            _stream: (Script, mpsc::Sender<()>),
            _running: std::sync::Arc<crate::speech::Ticket>,
        }

        impl Interrupted {
            fn heard(&self) -> u64 {
                let epoch = self.voice.lock().epoch;
                epoch.wrapping_add(self.player.generation())
            }
        }

        fn interrupted(fault: Fault) -> Interrupted {
            let log = Arc::new(Log::default());
            let gate = Arc::new(Gate::default());
            let stream = held(constant(10_000, 48_000));
            let source = stream.0.addr;
            let player = Arc::new(logged_player(&[source], Brittle::new(&log, fault, &gate)));
            let (voice, opened, mut client) =
                counting(timing(), true, Arc::clone(&player) as Arc<dyn Speaker>);
            let running = ticket();
            player
                .speak(&[&url(source)], Order::now(), running.completion())
                .unwrap();
            log.wait_for("write", 1);
            voice.start(1).unwrap();
            gate.wait_entered(1);
            assert!(!player.playing() && !player.quiet());
            expect_silence(&mut client);
            assert_eq!(voice.status().phase, "starting");
            assert_eq!(voice.status().run, 1);
            assert_eq!(opened.load(Ordering::SeqCst), 0);
            assert!(voice.lock().source.is_none());
            Interrupted {
                voice,
                player,
                opened,
                client,
                log,
                gate,
                _stream: stream,
                _running: running,
            }
        }

        #[test]
        fn a_player_that_fails_on_the_interrupt_ends_the_waiting_start_without_a_run() {
            let mut i = interrupted(Fault::Discard);
            i.gate.release();
            wait_phase(&i.voice, "idle");
            assert!(!i.player.healthy());
            wait_quiet(&i.player);
            expect_silence(&mut i.client);
            assert_eq!(i.voice.listening(), None);
            assert_eq!(i.voice.wake(i.heard(), "okay nabu"), Err(Refused::Outdated));
            assert_eq!(i.voice.start(1), Err(Refused::OutputFailed));
            expect_silence(&mut i.client);
            assert_eq!(i.opened.load(Ordering::SeqCst), 0);
            assert!(i.voice.lock().source.is_none());
            assert!(!i.voice.input_open());
            assert_eq!(i.voice.status().phase, "idle");
            assert_eq!(i.voice.status().run, 1);
            assert_eq!(i.voice.status().sent, 0);
            assert_eq!(i.log.count("discard"), 1);
        }

        #[test]
        fn a_player_that_survives_the_interrupt_lets_the_waiting_start_and_the_wake_word_run() {
            let mut i = interrupted(Fault::Never);
            i.gate.release();
            accept(&mut i.client);
            assert!(i.player.healthy() && i.player.quiet());
            assert_eq!(i.opened.load(Ordering::SeqCst), 1);
            assert_eq!(audio(&i.client.expect(AUDIO)).unwrap(), expected(1)[0]);
            assert_eq!(i.client.expect(AUDIO), [0x10, 1]);
            event(&mut i.client, EVENT_RUN_END);
            wait_phase(&i.voice, "idle");
            let heard = i.heard();
            assert_eq!(i.voice.listening(), Some(heard));
            assert_eq!(i.voice.wake(heard, "okay nabu"), Ok(()));
            assert_eq!(i.client.expect(RUN_REQUEST), run_request(Some("okay nabu")));
            assert_eq!(i.opened.load(Ordering::SeqCst), 2);
            assert_eq!(i.voice.status().run, 2);
            assert_eq!(i.log.count("discard"), 1);
        }

        #[test]
        fn a_start_that_finds_the_input_closed_keeps_its_old_answers() {
            let mut c = counted(timing(), false);
            assert_eq!(c.voice.start(1), Err(Refused::InputClosed));
            assert_eq!(c.opened(), 1);
            assert!(c.fake.calls().is_empty());
            assert_eq!(c.voice.status().run, 0);
            c.quiet_for_a_while_with(1);
            c.fake.busy.store(true, Ordering::SeqCst);
            c.voice.start(1).unwrap();
            assert_eq!(c.opened(), 1);
            c.fake.busy.store(false, Ordering::SeqCst);
            wait_phase(&c.voice, "idle");
            assert_eq!(c.opened(), 2);
            expect_silence(&mut c.client);
            assert!(!c.voice.input_open());
        }

        #[test]
        fn nothing_that_ends_the_wait_brings_the_source_back() {
            type Act = (&'static str, fn(&mut Counted));
            let acts: [Act; 5] = [
                ("stop", |c| c.voice.stop()),
                ("mute", |c| c.voice.set_mute(Mute::On)),
                ("unknown mute", |c| c.voice.set_mute(Mute::Unknown)),
                ("close", |c| c.voice.close()),
                ("announcement", |c| announce(&mut c.client, URL, "", false)),
            ];
            for (name, act) in acts {
                let mut c = busy(timing());
                act(&mut c);
                wait_phase(&c.voice, "idle");
                c.fake.busy.store(false, Ordering::SeqCst);
                if name == "close" {
                    thread::sleep(Duration::from_millis(100));
                } else {
                    c.quiet_for_a_while();
                }
                assert_eq!(c.opened(), 0, "{name}");
                assert!(!c.voice.input_open(), "{name}");
                assert_eq!(c.voice.status().sent, 0, "{name}");
            }
        }

        #[test]
        fn a_disconnect_while_waiting_does_not_start_for_the_next_client() {
            let c = busy(timing());
            drop(c.client);
            let started = Instant::now();
            while c.voice.status().subscribed {
                assert!(
                    started.elapsed() < Duration::from_secs(3),
                    "still subscribed"
                );
                thread::sleep(Duration::from_millis(1));
            }
            c.fake.busy.store(false, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(100));
            assert_eq!(c.opened.load(Ordering::SeqCst), 0);
            assert_eq!(c.voice.status().phase, "idle");
            assert!(!c.voice.input_open());
        }

        #[test]
        fn a_wait_that_does_not_end_gives_up_and_stays_given_up() {
            let mut c = busy(Timing {
                response: Duration::from_millis(150),
                ..timing()
            });
            let waited = Instant::now();
            wait_phase(&c.voice, "idle");
            assert!(waited.elapsed() >= Duration::from_millis(100));
            c.ends_idle_without_a_source();
            c.voice.start(1).unwrap();
            assert_eq!(c.voice.status().run, 2);
        }

        #[test]
        fn the_report_of_an_interrupted_answer_comes_before_the_new_run() {
            let mut c = counted(timing(), true);
            let (voice, fake) = (Arc::clone(&c.voice), Arc::clone(&c.fake));
            asked(&voice, &mut c.client);
            tts_end(&mut c.client, "url", URL.as_bytes());
            event(&mut c.client, EVENT_RUN_END);
            wait_phase(&voice, "idle");
            fake.calls();
            fake.busy.store(true, Ordering::SeqCst);
            let before = c.opened();
            voice.start(1).unwrap();
            assert_eq!(c.opened(), before);
            assert_eq!(fake.calls(), ["interrupt"]);
            fake.finish(false);
            assert!(c.client.expect(RESPONSE_FINISHED).is_empty());
            c.quiet_for_a_while_with(before);
            fake.busy.store(false, Ordering::SeqCst);
            accept(&mut c.client);
            assert_eq!(c.opened(), before + 1);
        }

        #[test]
        fn the_wake_word_waits_for_the_workers_too() {
            let (voice, fake, _, _client) = speaking();
            let heard = voice.listening().unwrap();
            fake.busy.store(true, Ordering::SeqCst);
            assert_eq!(voice.listening(), None);
            assert_eq!(voice.wake(heard, "okay nabu"), Err(Refused::Outdated));
            assert_eq!(voice.status().phase, "idle");
            fake.busy.store(false, Ordering::SeqCst);
            assert_eq!(voice.listening(), Some(heard));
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
