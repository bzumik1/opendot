use crate::frame::VOICE_RATE;
use crate::hardware::HardwareReading;
use crate::mute_sensor::Polarity;
use crate::timeline::{Anchor, AudioClock, FrameSpan, TimedReading};
use std::num::{NonZeroU32, NonZeroUsize};
use std::sync::atomic::{Ordering::SeqCst, compiler_fence};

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
    Unproven,
    HardwareUnconfirmed,
    Unsynced,
    RateUnqualified,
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
            Closed::Unproven => "switch-path-unproven",
            Closed::HardwareUnconfirmed => "hardware-unconfirmed",
            Closed::Unsynced => "unsynced",
            Closed::RateUnqualified => "rate-unqualified",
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

pub const SYNTHETIC_LATENCY_MS: u32 = 250;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub polarity: Polarity,
    pub latency_bound_ms: Option<NonZeroU32>,
}

impl Evidence {
    pub const NONE: Evidence = Evidence {
        polarity: Polarity::Unverified,
        latency_bound_ms: None,
    };

    pub fn complete(self) -> bool {
        self.polarity != Polarity::Unverified && self.latency_bound_ms.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Live(Evidence),
    Simulated(Evidence),
    Synthetic { latency_ms: u32 },
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Profile::Live(_) => "live",
            Profile::Simulated(_) => "simulated",
            Profile::Synthetic { .. } => "synthetic",
        }
    }

    pub fn latency_ms(self) -> Option<u32> {
        match self {
            Profile::Live(e) | Profile::Simulated(e) => match e.polarity {
                Polarity::Unverified => None,
                _ => e.latency_bound_ms.map(NonZeroU32::get),
            },
            Profile::Synthetic { latency_ms } => Some(latency_ms),
        }
    }

    pub fn needs_hardware(self) -> bool {
        matches!(self, Profile::Live(_) | Profile::Simulated(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub rate: u32,
    pub profile: Profile,
    pub open_hold: usize,
    pub max_reading_age: usize,
    pub max_reading_lead: usize,
    pub max_anchor_lead: usize,
    pub max_sync_error: usize,
    pub max_rate_error_ppm: u32,
    pub suspect_zero_run: usize,
    pub nonzero_while_muted: usize,
}

impl Policy {
    fn new(rate: u32, profile: Profile) -> Policy {
        let at_least = |ms: u64| (u64::from(rate) * ms).div_ceil(1000) as usize;
        let at_most = |ms: u64| (u64::from(rate) * ms / 1000) as usize;
        Policy {
            rate,
            profile,
            open_hold: at_least(250),
            max_reading_age: at_most(100),
            max_reading_lead: at_most(100),
            max_anchor_lead: at_most(100),
            max_sync_error: at_most(5),
            max_rate_error_ppm: 500,
            suspect_zero_run: at_most(50),
            nonzero_while_muted: at_most(50),
        }
    }

    pub fn live(rate: u32, evidence: Evidence) -> Policy {
        Policy::new(rate, Profile::Live(evidence))
    }

    pub fn simulated(rate: u32, evidence: Evidence) -> Policy {
        Policy::new(rate, Profile::Simulated(evidence))
    }

    pub fn synthetic(rate: u32) -> Policy {
        Policy::synthetic_with_latency(rate, SYNTHETIC_LATENCY_MS)
    }

    pub fn synthetic_with_latency(rate: u32, latency_ms: u32) -> Policy {
        Policy::new(rate, Profile::Synthetic { latency_ms })
    }

    pub fn switch_latency(&self) -> Option<usize> {
        let ms = u128::from(self.profile.latency_ms()?);
        let fastest = u128::from(self.rate) * (1_000_000 + u128::from(self.max_rate_error_ppm));
        Some((ms * fastest).div_ceil(1_000_000_000) as usize)
    }

    pub fn decimation(&self) -> usize {
        if self.rate >= VOICE_RATE && self.rate.is_multiple_of(VOICE_RATE) {
            (self.rate / VOICE_RATE) as usize
        } else {
            1
        }
    }

    pub fn retention(&self) -> usize {
        (self.max_reading_age + self.switch_latency().unwrap_or(0))
            .next_multiple_of(self.decimation())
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
    hardware: Result<Held, Closed>,
    last_taken_ns: Option<u64>,
    last_hardware_ns: Option<u64>,
    unmuted_since: Option<u64>,
    open: bool,
    state: Result<(), Closed>,
    delay: Vec<Box<[i32]>>,
    oldest: usize,
    zero_runs: Vec<usize>,
    live_run: usize,
    cut_reported: Option<Closed>,
    nonzero_reported: bool,
    events: Vec<Event>,
    event_limit: Option<NonZeroUsize>,
    events_dropped: u64,
    open_frames: u64,
    opened_at: u64,
    closures: u64,
}

impl Gate {
    pub fn new(policy: Policy, mics: Vec<usize>) -> Gate {
        let delay = mics
            .iter()
            .map(|_| vec![0; policy.retention()].into_boxed_slice())
            .collect();
        Gate {
            policy,
            frame: 0,
            clock: AudioClock::new(
                policy.rate,
                policy.max_sync_error,
                policy.max_rate_error_ppm,
            ),
            held: Err(Closed::NoReading),
            hardware: Err(Closed::HardwareUnconfirmed),
            last_taken_ns: None,
            last_hardware_ns: None,
            unmuted_since: None,
            open: false,
            state: Err(Closed::NoReading),
            delay,
            oldest: 0,
            zero_runs: vec![0; mics.len()],
            mics,
            live_run: 0,
            cut_reported: None,
            nonzero_reported: false,
            events: Vec::new(),
            event_limit: None,
            events_dropped: 0,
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
        for held in [&mut self.held, &mut self.hardware].into_iter().flatten() {
            if let Some(span) = self.clock.locate(held.taken_ns) {
                held.at = held.at.min(span.earliest);
            }
        }
    }

    pub fn observe(&mut self, timed: TimedReading) {
        match timed.reading {
            MuteReading::Unknown => {
                self.note_time(timed.taken_ns);
                self.shut(Closed::Unknown);
            }
            MuteReading::Muted => {
                if !self.held.is_ok_and(|h| h.muted) {
                    self.nonzero_reported = false;
                    self.live_run = 0;
                }
                self.note_time(timed.taken_ns);
                self.shut(Closed::Muted);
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
                    self.shut(reason);
                }
            }
        }
    }

    pub fn confirm_hardware(&mut self, reading: HardwareReading) {
        self.confirm(reading.timed());
    }

    pub fn confirm_simulated(&mut self, timed: TimedReading) {
        if matches!(self.policy.profile, Profile::Live(_)) {
            self.hardware = Err(Closed::HardwareUnconfirmed);
            self.shut(Closed::HardwareUnconfirmed);
            return;
        }
        self.confirm(timed);
    }

    fn confirm(&mut self, timed: TimedReading) {
        let confirmed = match timed.reading {
            MuteReading::Muted => Err(Closed::Muted),
            MuteReading::Unknown => Err(Closed::HardwareUnconfirmed),
            MuteReading::Unmuted => self
                .place(timed.taken_ns, self.last_hardware_ns)
                .and_then(|span| self.young(span).map(|()| span)),
        };
        let gap = confirmed.is_ok_and(|span| self.hardware_gap(span));
        if self.plausible(timed.taken_ns) {
            self.last_hardware_ns = self.last_hardware_ns.max(Some(timed.taken_ns));
        }
        self.hardware = confirmed.map(|span| Held {
            muted: false,
            taken_ns: timed.taken_ns,
            at: span.earliest,
        });
        if let Err(reason) = confirmed {
            self.shut(reason);
        } else if gap {
            self.shut(Closed::HardwareUnconfirmed);
        }
    }

    fn hardware_gap(&self, span: FrameSpan) -> bool {
        self.policy.profile.needs_hardware()
            && self
                .hardware
                .is_ok_and(|h| span.latest - h.at >= self.policy.max_reading_age as i128)
    }

    fn shut(&mut self, reason: Closed) {
        if self.open {
            self.close(reason);
        }
        self.refuse(reason);
        self.state = Err(reason);
    }

    fn place(&self, taken_ns: u64, last_ns: Option<u64>) -> Result<FrameSpan, Closed> {
        let span = self.clock.locate(taken_ns).ok_or(Closed::Unsynced)?;
        if span.latest - i128::from(self.frame) > self.policy.max_reading_lead as i128 {
            return Err(Closed::Unsynced);
        }
        if last_ns.is_some_and(|last| taken_ns <= last) {
            return Err(Closed::OutOfOrder);
        }
        Ok(span)
    }

    fn young(&self, span: FrameSpan) -> Result<(), Closed> {
        if i128::from(self.frame) - span.earliest >= self.policy.max_reading_age as i128 {
            return Err(Closed::Stale);
        }
        Ok(())
    }

    fn accept_unmuted(&mut self, taken_ns: u64) -> Result<(), Closed> {
        let span = self.place(taken_ns, self.last_taken_ns)?;
        self.last_taken_ns = Some(taken_ns);
        self.young(span)?;
        let now = i128::from(self.frame);
        let max_age = self.policy.max_reading_age as i128;
        let continues = self
            .held
            .is_ok_and(|h| !h.muted && span.latest - h.at < max_age);
        if !continues && self.open {
            self.shut(Closed::Stale);
        }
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

    fn plausible(&self, taken_ns: u64) -> bool {
        self.clock.locate(taken_ns).is_some_and(|s| {
            s.latest - i128::from(self.frame) <= self.policy.max_reading_lead as i128
        })
    }

    fn note_time(&mut self, taken_ns: u64) {
        if self.plausible(taken_ns) {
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

    pub fn events_dropped(&self) -> u64 {
        self.events_dropped
    }

    pub fn limit_events(&mut self, limit: NonZeroUsize) {
        self.event_limit = Some(limit);
        self.trim_events(limit);
    }

    fn record(&mut self, event: Event) {
        self.events.push(event);
        if let Some(limit) = self.event_limit {
            self.trim_events(limit);
        }
    }

    fn trim_events(&mut self, limit: NonZeroUsize) {
        let excess = self.events.len().saturating_sub(limit.get());
        if excess > 0 {
            self.events.drain(..excess);
            self.events_dropped += excess as u64;
        }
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
        self.hardware = Err(Closed::HardwareUnconfirmed);
        self.last_taken_ns = None;
        self.last_hardware_ns = None;
        self.state = Err(reason);
    }

    fn close(&mut self, reason: Closed) {
        self.wipe();
        self.closures += 1;
        if self.open {
            let retracted =
                (self.frame - self.opened_at).min(self.policy.retention() as u64) as usize;
            self.record(Event::Closed {
                frame: self.frame,
                reason,
                retracted,
            });
        }
        self.open = false;
    }

    fn wipe(&mut self) {
        for line in &mut self.delay {
            for sample in line {
                unsafe { std::ptr::write_volatile(sample, 0) };
            }
        }
        compiler_fence(SeqCst);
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
            self.record(if kind == Closed::SuspectCut {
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

    fn check_hardware(&mut self) -> Result<(), Closed> {
        if !self.policy.profile.needs_hardware() {
            return Ok(());
        }
        let age = self.hardware.map(|h| i128::from(self.frame) - h.at);
        if age.is_ok_and(|age| age >= self.policy.max_reading_age as i128) {
            self.hardware = Err(Closed::HardwareUnconfirmed);
        }
        self.hardware.map(|_| ())
    }

    fn decide(&mut self) -> Result<(), Closed> {
        if self.policy.switch_latency().is_none() {
            return Err(Closed::Unproven);
        }
        let held = self.held?;
        if i128::from(self.frame) - held.at >= self.policy.max_reading_age as i128 {
            self.refuse(Closed::Stale);
            return Err(Closed::Stale);
        }
        if held.muted {
            if self.live_run >= self.policy.nonzero_while_muted && !self.nonzero_reported {
                self.nonzero_reported = true;
                self.record(Event::NonZeroWhileMuted { frame: self.frame });
            }
            return Err(Closed::Muted);
        }
        if !self.clock.covers(self.frame) {
            self.refuse(Closed::Unsynced);
            return Err(Closed::Unsynced);
        }
        if let Err(reason) = self.check_hardware() {
            self.refuse(reason);
            return Err(reason);
        }
        if !self.clock.qualified() {
            return Err(Closed::RateUnqualified);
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
        let reach = self.frame + (n + self.policy.max_anchor_lead) as u64;
        if self.clock.covered_until().is_some_and(|end| end > reach) {
            self.clock.lose();
            self.interrupt(Closed::Unsynced);
        }
        let retention = self.delay.first().map_or(0, |line| line.len());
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
                self.record(Event::Opened { frame: self.frame });
            }
            self.open = open;
            self.state = state;
            let oldest = self.oldest;
            self.oldest = if oldest + 1 < retention {
                oldest + 1
            } else {
                0
            };
            for (line, &m) in self.delay.iter_mut().zip(&self.mics) {
                let input = if open { block[m][i] } else { 0 };
                let delayed = line
                    .get_mut(oldest)
                    .map_or(input, |slot| std::mem::replace(slot, input));
                block[m][i] = if open { delayed } else { 0 };
            }
            if open {
                self.open_frames += 1;
            }
            self.frame += 1;
        }
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.wipe();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 96_000;
    const BLOCK: u64 = 960;

    fn unmuted(frame: u64) -> TimedReading {
        TimedReading {
            reading: MuteReading::Unmuted,
            taken_ns: Anchor::nominal(frame, RATE).mono_ns,
        }
    }

    fn block(gate: &mut Gate, hardware: Option<u64>) {
        let f = gate.frames();
        gate.anchor(Anchor::nominal(f + BLOCK, RATE));
        if let Some(taken) = hardware {
            gate.confirm_hardware(HardwareReading::for_gate_tests(unmuted(taken)));
        }
        gate.observe(unmuted(f));
        gate.process(&mut [vec![7; BLOCK as usize]]);
    }

    fn live() -> Gate {
        let evidence = Evidence {
            polarity: Polarity::SetMeansMuted,
            latency_bound_ms: NonZeroU32::new(120),
        };
        let mut gate = Gate::new(Policy::live(RATE, evidence), vec![0]);
        for _ in 0..60 {
            let f = gate.frames();
            block(&mut gate, Some(f));
        }
        assert!(gate.is_open());
        gate
    }

    #[test]
    fn the_live_profile_opens_with_hardware_readings_and_closes_on_a_simulated_one() {
        let mut gate = live();
        let f = gate.frames();
        gate.anchor(Anchor::nominal(f + BLOCK, RATE));
        gate.confirm_simulated(unmuted(f));
        assert!(!gate.is_open());
        assert_eq!(gate.state(), Err(Closed::HardwareUnconfirmed));
        for _ in 0..60 {
            let f = gate.frames();
            block(&mut gate, None);
            gate.confirm_simulated(unmuted(f));
            assert!(!gate.is_open());
        }
    }

    #[test]
    fn a_gap_between_hardware_readings_closes_the_live_profile_from_100_ms() {
        for (ms, open) in [(99, true), (100, false), (101, false)] {
            let mut gate = live();
            let last = gate.frames() - BLOCK;
            for _ in 0..8 {
                block(&mut gate, None);
            }
            assert!(gate.is_open());
            gate.anchor(Anchor::nominal(gate.frames() + BLOCK, RATE));
            gate.confirm_hardware(HardwareReading::for_gate_tests(unmuted(last + ms * 96)));
            assert_eq!(gate.is_open(), open, "{ms} ms");
        }
    }
}
