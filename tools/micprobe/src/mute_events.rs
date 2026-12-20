use crate::mute::{MuteReading, SW_MUTE_DEVICE};
use crate::mute_sensor::{
    EV_SW, Identity, Opener, Polarity, Status, SwitchDevice, query_mute_switch, same_input,
    verify_mute_switch,
};
use crate::timeline::TimedReading;
use std::io;

pub const EVENT_BYTES: usize = 24;
pub const MAX_EVENTS_PER_POLL: usize = 1024;
pub const EVIOCSCLOCKID: u64 = (1 << 30) | (4 << 16) | ((b'E' as u64) << 8) | 0xa0;

const EVENTS_PER_READ: usize = 64;
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
pub(crate) const KEY_MUTE: u16 = 113;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const TIMESTAMP_STEP_NS: u64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub sec: i64,
    pub usec: i64,
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

fn part<const N: usize>(b: &[u8; EVENT_BYTES], from: usize) -> [u8; N] {
    std::array::from_fn(|i| b[from + i])
}

impl InputEvent {
    pub fn decode(b: &[u8; EVENT_BYTES]) -> InputEvent {
        InputEvent {
            sec: i64::from_ne_bytes(part(b, 0)),
            usec: i64::from_ne_bytes(part(b, 8)),
            kind: u16::from_ne_bytes(part(b, 16)),
            code: u16::from_ne_bytes(part(b, 18)),
            value: i32::from_ne_bytes(part(b, 20)),
        }
    }

    pub fn encode(&self) -> [u8; EVENT_BYTES] {
        let mut b = [0; EVENT_BYTES];
        b[..8].copy_from_slice(&self.sec.to_ne_bytes());
        b[8..16].copy_from_slice(&self.usec.to_ne_bytes());
        b[16..18].copy_from_slice(&self.kind.to_ne_bytes());
        b[18..20].copy_from_slice(&self.code.to_ne_bytes());
        b[20..].copy_from_slice(&self.value.to_ne_bytes());
        b
    }

    fn mute_key(&self) -> bool {
        self.kind == EV_KEY && self.code == KEY_MUTE
    }

    pub fn time_ns(&self) -> Option<u64> {
        let sec = u64::try_from(self.sec).ok()?;
        let usec = u64::try_from(self.usec).ok().filter(|&u| u < 1_000_000)?;
        sec.checked_mul(1_000_000_000)?.checked_add(usec * 1_000)
    }
}

pub trait EventDevice: SwitchDevice {
    fn use_monotonic_clock(&mut self) -> io::Result<()>;
    fn require_released_mute_key(&mut self) -> io::Result<()>;
    fn read_events(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub raw: bool,
    pub at_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poll {
    pub readings: Vec<TimedReading>,
    pub edges: Vec<Edge>,
    pub raw: Option<bool>,
    pub status: Status,
}

#[derive(Default)]
struct Drained {
    events: Vec<InputEvent>,
    doubt: Option<Status>,
    gone: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MuteKey {
    Idle,
    Pressed,
    Switched,
    Invalid,
}

impl MuteKey {
    fn key(&mut self, value: i32) {
        *self = match (*self, value) {
            (Self::Idle, 1) => Self::Pressed,
            (Self::Pressed | Self::Switched, 2) => *self,
            (Self::Switched, 0) => Self::Idle,
            _ => Self::Invalid,
        };
    }

    fn edge(&mut self) {
        *self = match self {
            Self::Idle => Self::Idle,
            Self::Pressed => Self::Switched,
            Self::Switched | Self::Invalid => Self::Invalid,
        };
    }
}

pub struct MuteEvents<O>
where
    O: Opener,
    O::Device: EventDevice,
{
    opener: O,
    device: Option<O::Device>,
    polarity: Polarity,
    identity: Option<Identity>,
    folded: Option<bool>,
    key: MuteKey,
    last_event_ns: u64,
    last_poll_ns: u64,
    opens: u64,
    failures: u64,
}

impl<O> MuteEvents<O>
where
    O: Opener,
    O::Device: EventDevice,
{
    pub fn new(opener: O, polarity: Polarity) -> MuteEvents<O> {
        MuteEvents {
            opener,
            device: None,
            polarity,
            identity: None,
            folded: None,
            key: MuteKey::Idle,
            last_event_ns: 0,
            last_poll_ns: 0,
            opens: 0,
            failures: 0,
        }
    }

    pub fn opens(&self) -> u64 {
        self.opens
    }

    pub fn failures(&self) -> u64 {
        self.failures
    }

    pub fn device_name(&self) -> Option<&str> {
        self.identity.as_ref().map(|i| i.name.as_str())
    }

    fn attach(&mut self) -> Result<(), Status> {
        let mut dev = self
            .opener
            .open()
            .map_err(|e| Status::OpenFailed(e.kind()))?;
        self.opens += 1;
        verify_mute_switch(&mut dev)?;
        same_input(&mut dev, &mut self.identity)?;
        dev.use_monotonic_clock()
            .map_err(|e| Status::ClockFailed(e.kind()))?;
        dev.require_released_mute_key()
            .map_err(|e| Status::QueryFailed(e.kind()))?;
        self.device = Some(dev);
        self.folded = None;
        self.last_event_ns = 0;
        self.last_poll_ns = 0;
        Ok(())
    }

    pub fn poll(&mut self, now_ns: impl FnMut() -> u64) -> Poll {
        self.poll_guarded(now_ns, || {})
    }

    pub fn poll_guarded(&mut self, mut now_ns: impl FnMut() -> u64, revoke: impl FnOnce()) -> Poll {
        let mut revoke = Some(revoke);
        let mut close = || {
            if let Some(revoke) = revoke.take() {
                revoke();
            }
        };
        let taken_ns = now_ns();
        let attaching = self.device.is_none();
        if attaching || self.key != MuteKey::Idle || taken_ns < self.last_poll_ns {
            close();
        }
        if attaching && let Err(status) = self.attach() {
            self.failures += 1;
            return self.conclude(taken_ns, Vec::new(), None, Some(status));
        }
        let Some(dev) = self.device.as_mut() else {
            return self.conclude(taken_ns, Vec::new(), None, Some(Status::Verifying));
        };
        let state = query_mute_switch(dev);
        if !matches!(state, Ok(raw) if self.polarity.reading(raw) == MuteReading::Unmuted
            && self.folded.is_none_or(|last| raw == last))
        {
            close();
        }
        let drained = drain(dev, &mut close);
        if drained.doubt.is_some() {
            close();
        }
        if drained
            .events
            .iter()
            .any(|e| e.kind == EV_SYN && e.code == SYN_DROPPED)
            && dev.require_released_mute_key().is_err()
        {
            self.key = MuteKey::Invalid;
        }
        if drained.gone || state.is_err() {
            self.device = None;
            self.failures += 1;
        }
        let mut doubt = state.err().or(drained.doubt);
        let edges = self.fold(&drained.events, now_ns(), &mut doubt);
        let raw = state.ok();
        if raw.is_some() && self.folded.is_some() && raw != self.folded {
            doubt = doubt.or(Some(Status::StateMismatch));
        }
        if taken_ns < self.last_poll_ns {
            doubt = doubt.or(Some(Status::BadTimestamp));
        }
        self.last_poll_ns = taken_ns;
        if attaching {
            doubt = doubt.or(Some(Status::Verifying));
        }
        if self.key != MuteKey::Idle || drained.events.iter().any(InputEvent::mute_key) {
            if doubt.is_some() {
                self.key = MuteKey::Invalid;
            } else if self.key == MuteKey::Invalid {
                doubt = Some(Status::BadSequence);
            } else {
                doubt = Some(Status::Changed);
            }
        }
        self.conclude(taken_ns, edges, raw, doubt)
    }

    fn fold(
        &mut self,
        events: &[InputEvent],
        now_ns: u64,
        doubt: &mut Option<Status>,
    ) -> Vec<Edge> {
        let mut edges = Vec::new();
        let mut dropping = false;
        for e in events {
            let report = e.kind == EV_SYN && e.code == SYN_REPORT;
            if e.kind == EV_SYN && e.code == SYN_DROPPED {
                dropping = true;
                self.folded = None;
                *doubt = doubt.or(Some(Status::EventsLost));
            }
            if report {
                dropping = false;
            }
            if e.mute_key() {
                if dropping {
                    self.key = MuteKey::Invalid;
                } else {
                    self.key.key(e.value);
                }
                continue;
            }
            if usize::from(e.kind) != EV_SW || usize::from(e.code) != SW_MUTE_DEVICE {
                continue;
            }
            let at_ns = match e.time_ns() {
                Some(t)
                    if t <= now_ns
                        && t >= self.last_event_ns
                        && t + TIMESTAMP_STEP_NS > self.last_poll_ns =>
                {
                    self.last_event_ns = t;
                    t
                }
                _ => {
                    *doubt = doubt.or(Some(Status::BadTimestamp));
                    now_ns
                }
            };
            let raw = e.value != 0;
            if !matches!(e.value, 0 | 1) || (!dropping && self.folded == Some(raw)) {
                *doubt = doubt.or(Some(Status::BadSequence));
            }
            if !dropping {
                self.key.edge();
                self.folded = Some(raw);
            }
            edges.push(Edge { raw, at_ns });
        }
        edges
    }

    fn conclude(
        &mut self,
        taken_ns: u64,
        edges: Vec<Edge>,
        raw: Option<bool>,
        doubt: Option<Status>,
    ) -> Poll {
        let at = |reading, taken_ns| TimedReading { reading, taken_ns };
        let mut readings: Vec<TimedReading> = edges
            .iter()
            .filter(|e| self.polarity.reading(e.raw) == MuteReading::Muted)
            .map(|e| at(MuteReading::Muted, e.at_ns))
            .collect();
        let state = raw.map_or(MuteReading::Unknown, |r| self.polarity.reading(r));
        if doubt.is_some() || state == MuteReading::Unknown {
            readings.push(at(MuteReading::Unknown, taken_ns));
        }
        if state == MuteReading::Muted {
            readings.push(at(MuteReading::Muted, taken_ns));
        }
        let settled = doubt.is_none() && edges.is_empty();
        if settled && state == MuteReading::Unmuted {
            readings.push(at(MuteReading::Unmuted, taken_ns));
        }
        self.folded = if matches!(doubt, None | Some(Status::Changed)) {
            raw
        } else {
            None
        };
        let status = match doubt {
            Some(status) => status,
            None if self.polarity == Polarity::Unverified => Status::PolarityUnverified,
            None if !settled => Status::Changed,
            None => Status::Ok,
        };
        Poll {
            readings,
            edges,
            raw,
            status,
        }
    }
}

fn drain(dev: &mut impl EventDevice, close: &mut impl FnMut()) -> Drained {
    let mut out = Drained::default();
    let mut buf = [0u8; EVENTS_PER_READ * EVENT_BYTES];
    let mut interruptions = 0;
    while out.events.len() < MAX_EVENTS_PER_POLL {
        let remaining = MAX_EVENTS_PER_POLL - out.events.len();
        let buf = &mut buf[..remaining.min(EVENTS_PER_READ) * EVENT_BYTES];
        let n = match dev.read_events(buf) {
            Ok(0) => {
                out.doubt = Some(Status::ReadFailed(io::ErrorKind::UnexpectedEof));
                out.gone = true;
                return out;
            }
            Ok(n) if n > buf.len() => {
                out.doubt = Some(Status::ReadFailed(io::ErrorKind::InvalidData));
                out.gone = true;
                return out;
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let whole = out
                    .events
                    .last()
                    .is_none_or(|e| e.kind == EV_SYN && e.code == SYN_REPORT);
                if !whole {
                    out.doubt = Some(Status::PartialRead);
                }
                return out;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted && interruptions < 8 => {
                interruptions += 1;
                continue;
            }
            Err(e) => {
                out.doubt = Some(Status::ReadFailed(e.kind()));
                out.gone = true;
                return out;
            }
        };
        let (events, rest) = buf[..n].as_chunks::<EVENT_BYTES>();
        for event in events.iter().map(InputEvent::decode) {
            if event.mute_key()
                || (event.kind == EV_SYN && event.code == SYN_DROPPED)
                || (usize::from(event.kind) == EV_SW && usize::from(event.code) == SW_MUTE_DEVICE)
            {
                close();
            }
            out.events.push(event);
        }
        if !rest.is_empty() {
            out.doubt = Some(Status::PartialRead);
            out.gone = true;
            return out;
        }
    }
    out.doubt = Some(Status::EventFlood);
    out
}
