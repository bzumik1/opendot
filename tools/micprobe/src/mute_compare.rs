use crate::cpld::{DirectRead, Fault, MAX_AGE_NS, MAX_SPAN_NS};
use crate::mute_events::{Edge, Poll};
use crate::mute_sensor::Status;

pub const SETTLE_NS: u64 = 1_000_000_000;
pub const MAX_GAP_NS: u64 = 500_000_000;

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
    seen_ns: u64,
}

fn usable(poll: &Poll) -> Option<bool> {
    match poll.status {
        Status::Ok | Status::PolarityUnverified | Status::Changed => poll.raw,
        _ => None,
    }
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
        let evdev = usable(poll);
        if evdev.is_some() {
            self.edges.extend(&poll.edges);
        } else {
            self.edges.clear();
        }
        let before = self.difference.take().filter(|_| poll.edges.is_empty());
        let Some(read) = direct else {
            return Comparison {
                verdict: Verdict::NoDirect,
                between: Between::NoInterval,
            };
        };
        Comparison {
            between: self.between(read, active_low),
            verdict: self.verdict(read, active_low, evdev, before, now_ns),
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
        before: Option<Difference>,
        now_ns: u64,
    ) -> Verdict {
        if read.age_ns(now_ns) > MAX_AGE_NS {
            return Verdict::StaleDirect;
        }
        let Some(evdev) = evdev else {
            return Verdict::NoEvdev;
        };
        if evdev ^ active_low == read.raw {
            return Verdict::Agree;
        }
        let since_ns = before
            .filter(|d| (d.direct, d.evdev) == (read.raw, evdev))
            .filter(|d| read.begin_ns.saturating_sub(d.seen_ns) <= MAX_GAP_NS)
            .map_or(read.end_ns, |d| d.since_ns);
        self.difference = Some(Difference {
            direct: read.raw,
            evdev,
            since_ns,
            seen_ns: read.end_ns,
        });
        let for_ns = read.begin_ns.saturating_sub(since_ns);
        if for_ns >= SETTLE_NS {
            Verdict::Mismatch { for_ns }
        } else {
            Verdict::Settling { for_ns }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Tally {
    pub reads: u32,
    pub busy: u32,
    pub faults: u32,
    pub agree: u32,
    pub mismatches: u32,
    pub pulses: u32,
    pub stale: u32,
    pub evdev_lost: u32,
    end: Option<Verdict>,
}

impl Tally {
    pub fn add(&mut self, direct: &Result<DirectRead, Fault>, poll: &Poll, found: &Comparison) {
        let first = self.end.is_none();
        let verifying = first && poll.status == Status::Verifying;
        match direct {
            Ok(_) => self.reads += 1,
            Err(Fault::Busy) => self.busy += 1,
            Err(_) => self.faults += 1,
        }
        self.evdev_lost += u32::from(usable(poll).is_none() && !verifying);
        self.stale += u32::from(found.verdict == Verdict::StaleDirect);
        self.agree += u32::from(found.verdict == Verdict::Agree);
        self.mismatches += u32::from(matches!(found.verdict, Verdict::Mismatch { .. }));
        self.pulses += u32::from(matches!(found.between, Between::PulseSeen { .. }));
        self.end = Some(found.verdict);
    }

    pub fn end(&self) -> String {
        self.end.map_or("none".to_string(), Verdict::name)
    }

    pub fn passed(&self) -> bool {
        self.end == Some(Verdict::Agree)
            && self.faults + self.mismatches + self.pulses + self.stale + self.evdev_lost == 0
    }
}
