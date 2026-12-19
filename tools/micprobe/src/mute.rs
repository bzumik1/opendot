use crate::timeline::{Anchor, AudioClock, TimedReading};
use std::collections::VecDeque;

pub const SW_MUTE_DEVICE: usize = 0x0e;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteReading {
    Muted,
    Unmuted,
    Unknown,
}

impl MuteReading {
    pub fn parse(s: &str) -> Option<MuteReading> {
        match s {
            "muted" => Some(MuteReading::Muted),
            "unmuted" => Some(MuteReading::Unmuted),
            "unknown" => Some(MuteReading::Unknown),
            _ => None,
        }
    }

    pub fn from_switch_bits(bits: Option<&[u8]>) -> MuteReading {
        match bits.and_then(|b| b.get(SW_MUTE_DEVICE / 8)) {
            None => MuteReading::Unknown,
            Some(byte) if byte & (1 << (SW_MUTE_DEVICE % 8)) != 0 => MuteReading::Muted,
            Some(_) => MuteReading::Unmuted,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closed {
    NoReading,
    Unknown,
    Stale,
    Muted,
    Settling,
    SuspectCut,
    PartialCut,
    Unsynced,
    OutOfOrder,
    Xrun,
    Fault,
}

impl Closed {
    pub fn name(self) -> &'static str {
        match self {
            Closed::NoReading => "no-reading",
            Closed::Unknown => "unknown",
            Closed::Stale => "stale",
            Closed::Muted => "muted",
            Closed::Settling => "settling",
            Closed::SuspectCut => "suspect-cut",
            Closed::PartialCut => "partial-cut",
            Closed::Unsynced => "unsynced",
            Closed::OutOfOrder => "out-of-order",
            Closed::Xrun => "xrun",
            Closed::Fault => "fault",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Opened {
        frame: u64,
    },
    Closed {
        frame: u64,
        reason: Closed,
        retracted: usize,
    },
    SuspectCut {
        frame: u64,
    },
    PartialCut {
        frame: u64,
        silent: usize,
    },
    NonZeroWhileMuted {
        frame: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub rate: u32,
    pub open_hold: usize,
    pub max_reading_age: usize,
    pub max_reading_lead: usize,
    pub max_sync_error: usize,
    pub assumed_switch_latency: usize,
    pub suspect_zero_run: usize,
    pub nonzero_while_muted: usize,
}

impl Policy {
    pub fn for_rate(rate: u32) -> Policy {
        let at_least = |ms: u64| (u64::from(rate) * ms).div_ceil(1000) as usize;
        let at_most = |ms: u64| (u64::from(rate) * ms / 1000) as usize;
        Policy {
            rate,
            open_hold: at_least(250),
            max_reading_age: at_most(100),
            max_reading_lead: at_most(100),
            max_sync_error: at_most(5),
            assumed_switch_latency: at_least(70),
            suspect_zero_run: at_most(50),
            nonzero_while_muted: at_most(50),
        }
    }

    pub fn retention(&self) -> usize {
        self.max_reading_age + self.assumed_switch_latency
    }
}

#[derive(Clone, Copy, Debug)]
struct Held {
    muted: bool,
    taken_ns: u64,
    at: i128,
}

#[derive(Clone, Debug)]
pub struct Gate {
    policy: Policy,
    mics: Vec<usize>,
    frame: u64,
    clock: AudioClock,
    held: Result<Held, Closed>,
    last_taken_ns: Option<u64>,
    unmuted_since: Option<u64>,
    open: bool,
    state: Result<(), Closed>,
    delay: Vec<VecDeque<i32>>,
    zero_runs: Vec<usize>,
    live_run: usize,
    cut_reported: Option<Closed>,
    nonzero_reported: bool,
    events: Vec<Event>,
    open_frames: u64,
    opened_at: u64,
    closures: u64,
}

impl Gate {
    pub fn new(policy: Policy, mics: Vec<usize>) -> Gate {
        let delay = mics
            .iter()
            .map(|_| VecDeque::from(vec![0; policy.retention()]))
            .collect();
        Gate {
            policy,
            frame: 0,
            clock: AudioClock::new(policy.rate, policy.max_sync_error),
            held: Err(Closed::NoReading),
            last_taken_ns: None,
            unmuted_since: None,
            open: false,
            state: Err(Closed::NoReading),
            delay,
            zero_runs: vec![0; mics.len()],
            mics,
            live_run: 0,
            cut_reported: None,
            nonzero_reported: false,
            events: Vec::new(),
            open_frames: 0,
            opened_at: 0,
            closures: 0,
        }
    }

    pub fn anchor(&mut self, anchor: Anchor) {
        if !self.clock.set(anchor) {
            self.interrupt(Closed::Unsynced);
            return;
        }
        if let Ok(held) = &mut self.held
            && let Some(span) = self.clock.locate(held.taken_ns)
        {
            held.at = held.at.min(span.earliest);
        }
    }

    pub fn observe(&mut self, timed: TimedReading) {
        match timed.reading {
            MuteReading::Unknown => {
                self.note_time(timed.taken_ns);
                self.refuse(Closed::Unknown);
            }
            MuteReading::Muted => {
                if !self.held.is_ok_and(|h| h.muted) {
                    self.nonzero_reported = false;
                    self.live_run = 0;
                }
                self.note_time(timed.taken_ns);
                self.unmuted_since = None;
                self.held = Ok(Held {
                    muted: true,
                    taken_ns: timed.taken_ns,
                    at: self
                        .clock
                        .locate(timed.taken_ns)
                        .map_or(i128::from(self.frame), |s| s.earliest),
                });
            }
            MuteReading::Unmuted => {
                if let Err(reason) = self.accept_unmuted(timed.taken_ns) {
                    self.refuse(reason);
                }
            }
        }
    }

    fn accept_unmuted(&mut self, taken_ns: u64) -> Result<(), Closed> {
        let span = self.clock.locate(taken_ns).ok_or(Closed::Unsynced)?;
        let now = i128::from(self.frame);
        if span.latest - now > self.policy.max_reading_lead as i128 {
            return Err(Closed::Unsynced);
        }
        if self.last_taken_ns.is_some_and(|last| taken_ns <= last) {
            return Err(Closed::OutOfOrder);
        }
        self.last_taken_ns = Some(taken_ns);
        let max_age = self.policy.max_reading_age as i128;
        if now - span.earliest >= max_age {
            return Err(Closed::Stale);
        }
        let continues = self
            .held
            .is_ok_and(|h| !h.muted && span.latest - h.at < max_age);
        if !continues || self.unmuted_since.is_none() {
            self.unmuted_since = Some(span.latest.max(now) as u64);
            self.cut_reported = None;
        }
        self.held = Ok(Held {
            muted: false,
            taken_ns,
            at: span.earliest,
        });
        Ok(())
    }

    fn note_time(&mut self, taken_ns: u64) {
        let plausible = self.clock.locate(taken_ns).is_some_and(|s| {
            s.latest - i128::from(self.frame) <= self.policy.max_reading_lead as i128
        });
        if plausible {
            self.last_taken_ns = self.last_taken_ns.max(Some(taken_ns));
        }
    }

    fn refuse(&mut self, reason: Closed) {
        self.held = Err(reason);
        self.unmuted_since = None;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn state(&self) -> Result<(), Closed> {
        self.state
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn open_frames(&self) -> u64 {
        self.open_frames
    }

    pub fn frames(&self) -> u64 {
        self.frame
    }

    pub fn closures(&self) -> u64 {
        self.closures
    }

    pub fn policy(&self) -> Policy {
        self.policy
    }

    pub fn fault(&mut self) {
        self.clock.lose();
        self.interrupt(Closed::Fault);
    }

    pub fn xrun(&mut self) {
        self.clock.lose();
        self.interrupt(Closed::Xrun);
    }

    fn interrupt(&mut self, reason: Closed) {
        self.close(reason);
        self.refuse(reason);
        self.last_taken_ns = None;
        self.state = Err(reason);
    }

    fn close(&mut self, reason: Closed) {
        for d in &mut self.delay {
            d.iter_mut().for_each(|v| *v = 0);
        }
        self.closures += 1;
        if self.open {
            let retracted =
                (self.frame - self.opened_at).min(self.policy.retention() as u64) as usize;
            self.events.push(Event::Closed {
                frame: self.frame,
                reason,
                retracted,
            });
        }
        self.open = false;
    }

    fn cut(&mut self) -> Option<Closed> {
        let silent = self
            .zero_runs
            .iter()
            .filter(|&&run| run >= self.policy.suspect_zero_run)
            .count();
        if silent == 0 {
            return None;
        }
        let kind = if silent == self.zero_runs.len() {
            Closed::SuspectCut
        } else {
            Closed::PartialCut
        };
        if self.cut_reported != Some(kind) {
            self.cut_reported = Some(kind);
            self.events.push(if kind == Closed::SuspectCut {
                Event::SuspectCut { frame: self.frame }
            } else {
                Event::PartialCut {
                    frame: self.frame,
                    silent,
                }
            });
        }
        Some(kind)
    }

    fn decide(&mut self) -> Result<(), Closed> {
        let held = self.held?;
        if i128::from(self.frame) - held.at >= self.policy.max_reading_age as i128 {
            self.refuse(Closed::Stale);
            return Err(Closed::Stale);
        }
        if held.muted {
            if self.live_run >= self.policy.nonzero_while_muted && !self.nonzero_reported {
                self.nonzero_reported = true;
                self.events
                    .push(Event::NonZeroWhileMuted { frame: self.frame });
            }
            return Err(Closed::Muted);
        }
        if !self.clock.covers(self.frame) {
            self.refuse(Closed::Unsynced);
            return Err(Closed::Unsynced);
        }
        let since = self.unmuted_since.unwrap_or(self.frame);
        if let Some(kind) = self.cut() {
            self.unmuted_since = Some(since.max(self.frame));
            return Err(kind);
        }
        if self.frame.saturating_sub(since) < self.policy.open_hold as u64 {
            return Err(Closed::Settling);
        }
        Ok(())
    }

    fn track_levels(&mut self, block: &[Vec<i32>], i: usize) {
        let mut any_live = false;
        for (run, &m) in self.zero_runs.iter_mut().zip(&self.mics) {
            if block[m][i] == 0 {
                *run += 1;
            } else {
                *run = 0;
                any_live = true;
            }
        }
        self.live_run = if any_live { self.live_run + 1 } else { 0 };
        if self.zero_runs.iter().all(|&run| run == 0) {
            self.cut_reported = None;
        }
    }

    fn block_frames(&self, block: &[Vec<i32>]) -> Option<usize> {
        let n = block.first()?.len();
        let whole =
            block.iter().all(|c| c.len() == n) && self.mics.iter().all(|&m| m < block.len());
        whole.then_some(n)
    }

    #[allow(clippy::needless_range_loop)]
    pub fn process(&mut self, block: &mut [Vec<i32>]) {
        let Some(n) = self.block_frames(block) else {
            for &m in &self.mics {
                if let Some(c) = block.get_mut(m) {
                    c.fill(0);
                }
            }
            self.fault();
            return;
        };
        for i in 0..n {
            self.track_levels(block, i);
            let state = self.decide();
            let open = state.is_ok();
            if let Err(reason) = state
                && self.open
            {
                self.close(reason);
            } else if !self.open && open {
                self.opened_at = self.frame;
                self.events.push(Event::Opened { frame: self.frame });
            }
            self.open = open;
            self.state = state;
            for (k, &m) in self.mics.iter().enumerate() {
                let input = if open { block[m][i] } else { 0 };
                self.delay[k].push_back(input);
                let delayed = self.delay[k].pop_front().unwrap_or(0);
                block[m][i] = if open { delayed } else { 0 };
            }
            if open {
                self.open_frames += 1;
            }
            self.frame += 1;
        }
    }
}
