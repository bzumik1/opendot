use crate::cpld::{DirectRead, MAX_AGE_NS, MAX_SPAN_NS};
use crate::mute_events::{Edge, Poll};
use crate::mute_sensor::Status;

pub const SETTLE_NS: u64 = 1_000_000_000;

const TIMESTAMP_STEP_NS: u64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    NoDirect,
    NoEvdev,
    StaleDirect,
    Agree,
    Settling { for_ns: u64 },
    Mismatch { for_ns: u64 },
}

impl Verdict {
    pub fn name(self) -> String {
        match self {
            Verdict::NoDirect => "no-direct".to_string(),
            Verdict::NoEvdev => "no-evdev".to_string(),
            Verdict::StaleDirect => "stale-direct".to_string(),
            Verdict::Agree => "agree".to_string(),
            Verdict::Settling { for_ns } => format!("settling:{}ms", for_ns / 1_000_000),
            Verdict::Mismatch { for_ns } => format!("mismatch:{}ms", for_ns / 1_000_000),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Between {
    NoInterval,
    Changed,
    PulseSeen { at_ns: u64 },
    PulseNotExcluded,
}

impl Between {
    pub fn name(self) -> &'static str {
        match self {
            Between::NoInterval => "no-interval",
            Between::Changed => "changed",
            Between::PulseSeen { .. } => "pulse-seen",
            Between::PulseNotExcluded => "pulse-not-excluded",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub verdict: Verdict,
    pub between: Between,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Difference {
    direct: bool,
    evdev: bool,
    since_ns: u64,
}

#[derive(Clone, Debug)]
pub struct Comparator {
    last: Option<DirectRead>,
    edges: Vec<Edge>,
    difference: Option<Difference>,
}

impl Default for Comparator {
    fn default() -> Comparator {
        Comparator::new()
    }
}

impl Comparator {
    pub fn new() -> Comparator {
        Comparator {
            last: None,
            edges: Vec::new(),
            difference: None,
        }
    }

    pub fn observe(
        &mut self,
        direct: Option<DirectRead>,
        active_low: bool,
        poll: &Poll,
        now_ns: u64,
    ) -> Comparison {
        let evdev = match poll.status {
            Status::Ok | Status::PolarityUnverified | Status::Changed => poll.raw,
            _ => None,
        };
        if evdev.is_some() {
            self.edges.extend(&poll.edges);
        } else {
            self.edges.clear();
        }
        let Some(read) = direct else {
            return Comparison {
                verdict: Verdict::NoDirect,
                between: Between::NoInterval,
            };
        };
        Comparison {
            between: self.between(read, active_low),
            verdict: self.verdict(read, active_low, evdev, now_ns),
        }
    }

    fn between(&mut self, read: DirectRead, active_low: bool) -> Between {
        let before_read = |e: &Edge| e.at_ns + TIMESTAMP_STEP_NS < read.begin_ns;
        let last = self.last.replace(read);
        let edges: Vec<Edge> = self.edges.extract_if(.., |e| before_read(e)).collect();
        let Some(last) = last else {
            return Between::NoInterval;
        };
        if last.raw != read.raw {
            return Between::Changed;
        }
        edges
            .iter()
            .find(|e| e.raw ^ active_low != read.raw && e.at_ns > last.end_ns + MAX_SPAN_NS)
            .map_or(Between::PulseNotExcluded, |e| Between::PulseSeen {
                at_ns: e.at_ns,
            })
    }

    fn verdict(
        &mut self,
        read: DirectRead,
        active_low: bool,
        evdev: Option<bool>,
        now_ns: u64,
    ) -> Verdict {
        if read.age_ns(now_ns) > MAX_AGE_NS {
            return Verdict::StaleDirect;
        }
        let Some(evdev) = evdev else {
            return Verdict::NoEvdev;
        };
        if evdev ^ active_low == read.raw {
            self.difference = None;
            return Verdict::Agree;
        }
        let found = Difference {
            direct: read.raw,
            evdev,
            since_ns: read.end_ns,
        };
        let known = self
            .difference
            .filter(|d| (d.direct, d.evdev) == (found.direct, found.evdev))
            .unwrap_or(found);
        self.difference = Some(known);
        let for_ns = read.begin_ns.saturating_sub(known.since_ns);
        if for_ns >= SETTLE_NS {
            Verdict::Mismatch { for_ns }
        } else {
            Verdict::Settling { for_ns }
        }
    }
}
