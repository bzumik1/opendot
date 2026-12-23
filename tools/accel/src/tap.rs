use crate::{
    Error, Result,
    files::{self, Files},
};
use std::{collections::VecDeque, time::Duration};

pub const RECORD: usize = 16;

const GESTURE: u64 = 7;
const SINGLETAP: u64 = 4;
const DOUBLETAP: u64 = 5;
const ACCEL: u64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapSupport {
    pub single: bool,
    pub double: bool,
}

impl TapSupport {
    pub fn any(&self) -> bool {
        self.single || self.double
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapKind {
    Single,
    Double,
}

impl TapKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TapKind::Single => "single",
            TapKind::Double => "double",
        }
    }

    pub fn attribute(self) -> &'static str {
        match self {
            TapKind::Single => "in_accel_gesture_singletap_en",
            TapKind::Double => "in_accel_gesture_doubletap_en",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapEvent {
    pub kind: TapKind,
    pub timestamp_ns: i64,
}

pub fn path(device: &str, kind: TapKind) -> String {
    format!("bus/iio/devices/{device}/events/{}", kind.attribute())
}

pub fn support(files: &dyn Files, device: &str) -> Result<TapSupport> {
    let present = |kind| files::optional(files, &path(device, kind)).map(|t| t.is_some());
    Ok(TapSupport {
        single: present(TapKind::Single)?,
        double: present(TapKind::Double)?,
    })
}

pub fn decode(record: &[u8; RECORD]) -> Option<TapEvent> {
    let id = u64::from_ne_bytes(record[..8].try_into().ok()?);
    let timestamp_ns = i64::from_ne_bytes(record[8..].try_into().ok()?);
    if id >> 56 & 0xff != GESTURE || id >> 32 & 0xff != ACCEL {
        return None;
    }
    let kind = match id >> 48 & 0x7f {
        SINGLETAP => TapKind::Single,
        DOUBLETAP => TapKind::Double,
        _ => return None,
    };
    Some(TapEvent { kind, timestamp_ns })
}

#[derive(Clone, Debug)]
pub struct Debounce {
    window_ns: i128,
    last: [Option<i64>; 2],
}

impl Debounce {
    pub const DEFAULT: Duration = Duration::from_millis(200);

    pub fn new(window: Duration) -> Self {
        Debounce {
            window_ns: window.as_nanos() as i128,
            last: [None; 2],
        }
    }

    pub fn accept(&mut self, event: &TapEvent) -> bool {
        let slot = &mut self.last[event.kind.index()];
        if let Some(last) = *slot {
            let elapsed = i128::from(event.timestamp_ns) - i128::from(last);
            if (0..self.window_ns).contains(&elapsed) {
                return false;
            }
        }
        *slot = Some(event.timestamp_ns);
        true
    }
}

pub enum Wake {
    Events(Vec<u8>),
    Timeout,
    Stopped,
}

pub trait EventSource {
    fn wait(&mut self) -> Result<Wake>;
}

impl<S: EventSource + ?Sized> EventSource for &mut S {
    fn wait(&mut self) -> Result<Wake> {
        (**self).wait()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Event(TapEvent),
    Timeout,
    Stopped,
}

pub struct Monitor<S> {
    source: S,
    debounce: Debounce,
    queue: VecDeque<TapEvent>,
    pub ignored: u64,
    pub debounced: u64,
}

impl<S: EventSource> Monitor<S> {
    pub fn new(source: S, debounce: Debounce) -> Self {
        Monitor {
            source,
            debounce,
            queue: VecDeque::new(),
            ignored: 0,
            debounced: 0,
        }
    }

    pub fn step(&mut self) -> Result<Next> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Ok(Next::Event(event));
            }
            match self.source.wait()? {
                Wake::Timeout => return Ok(Next::Timeout),
                Wake::Stopped => return Ok(Next::Stopped),
                Wake::Events(bytes) => self.ingest(&bytes)?,
            }
        }
    }

    fn ingest(&mut self, bytes: &[u8]) -> Result<()> {
        let (records, rest) = bytes.as_chunks::<RECORD>();
        if !rest.is_empty() {
            return Err(Error::invalid(
                "event fd",
                format!("{} bytes is not a multiple of {RECORD}", bytes.len()),
            ));
        }
        for record in records {
            match decode(record) {
                None => self.ignored += 1,
                Some(event) if self.debounce.accept(&event) => self.queue.push_back(event),
                Some(_) => self.debounced += 1,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: u64, channel: u64, timestamp: i64) -> [u8; RECORD] {
        let id = 7u64 << 56 | kind << 48 | channel << 32;
        let mut out = [0; RECORD];
        out[..8].copy_from_slice(&id.to_ne_bytes());
        out[8..].copy_from_slice(&timestamp.to_ne_bytes());
        out
    }

    #[test]
    fn decodes_gestures_on_acceleration_only() {
        assert_eq!(
            decode(&record(4, 3, 42)),
            Some(TapEvent {
                kind: TapKind::Single,
                timestamp_ns: 42
            })
        );
        assert_eq!(
            decode(&record(5, 3, -7)),
            Some(TapEvent {
                kind: TapKind::Double,
                timestamp_ns: -7
            })
        );
        assert_eq!(decode(&record(1, 3, 1)), None);
        assert_eq!(decode(&record(4, 4, 1)), None);
        let mut thresh = record(4, 3, 1);
        thresh[7] = 0;
        assert_eq!(decode(&thresh), None);
    }

    fn tap(kind: TapKind, ms: i64) -> TapEvent {
        TapEvent {
            kind,
            timestamp_ns: ms * 1_000_000,
        }
    }

    #[test]
    fn debounce_drops_only_same_kind_inside_the_window() {
        let mut d = Debounce::new(Debounce::DEFAULT);
        assert!(d.accept(&tap(TapKind::Single, 1000)));
        assert!(d.accept(&tap(TapKind::Double, 1050)));
        assert!(!d.accept(&tap(TapKind::Single, 1199)));
        assert!(!d.accept(&tap(TapKind::Single, 1000)));
        assert!(d.accept(&tap(TapKind::Single, 1200)));
        assert!(!d.accept(&tap(TapKind::Single, 1399)));
        assert!(d.accept(&tap(TapKind::Single, 1400)));
    }

    #[test]
    fn dropped_events_do_not_extend_the_window() {
        let mut d = Debounce::new(Debounce::DEFAULT);
        assert!(d.accept(&tap(TapKind::Single, 0)));
        assert!(!d.accept(&tap(TapKind::Single, 150)));
        assert!(d.accept(&tap(TapKind::Single, 210)));
    }

    #[test]
    fn clock_going_back_is_accepted_and_resets() {
        let mut d = Debounce::new(Debounce::DEFAULT);
        assert!(d.accept(&tap(TapKind::Single, 5000)));
        assert!(d.accept(&tap(TapKind::Single, 100)));
        assert!(!d.accept(&tap(TapKind::Single, 250)));
        assert!(d.accept(&tap(TapKind::Single, 300)));
    }

    #[test]
    fn zero_window_keeps_everything() {
        let mut d = Debounce::new(Duration::ZERO);
        assert!(d.accept(&tap(TapKind::Single, 1)));
        assert!(d.accept(&tap(TapKind::Single, 1)));
    }
}
