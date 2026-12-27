use super::{
    Clock, Tap,
    tap::{Pushed, Rearm, Shared},
};
use micprobe::{
    frame::{Layout, Sku, UL9_CHANNELS, UL9_RATE},
    mute::{Closed, Event, MuteReading, Policy, Profile},
    mute_events::{EventDevice, MuteEvents},
    mute_sensor::{Opener, Polarity, Status},
    split::{Output, Pipeline, Selection},
    timeline::Anchor,
    wipe::Wiped,
};
use std::{fmt, mem::take, num::NonZeroUsize, sync::Arc};

pub const MAX_LATENCY_MS: u32 = 1000;
pub const EVENTS_KEPT: usize = 256;

pub(crate) mod sealed {
    pub trait Sealed {}
}

pub trait SimulatedSwitch: Opener<Device: EventDevice> + sealed::Sealed {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Captured {
    pub mono_ns: u64,
    pub uncertainty_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Gate(Closed),
    Switch(Status),
    Malformed,
    Clock,
    Overflow,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::Gate(closed) => f.write_str(closed.name()),
            Reason::Switch(status) => f.write_str(&status.name()),
            Reason::Malformed => f.write_str("malformed-block"),
            Reason::Clock => f.write_str("clock"),
            Reason::Overflow => f.write_str("overflow"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    Rearming,
    Closed(Reason),
}

fn acceptable(policy: &Policy) -> bool {
    let limit = Policy::synthetic(UL9_RATE);
    let Profile::Synthetic { latency_ms } = policy.profile else {
        return false;
    };
    latency_ms <= MAX_LATENCY_MS
        && policy.rate == limit.rate
        && policy.open_hold >= limit.open_hold
        && (1..=limit.max_reading_age).contains(&policy.max_reading_age)
        && policy.max_reading_lead <= limit.max_reading_lead
        && policy.max_sync_error <= limit.max_sync_error
        && policy.max_anchor_lead <= limit.max_anchor_lead
        && policy.max_rate_error_ppm <= limit.max_rate_error_ppm
        && policy.suspect_zero_run <= limit.suspect_zero_run
        && policy.nonzero_while_muted <= limit.nonzero_while_muted
}

pub struct Input<O>
where
    O: SimulatedSwitch,
{
    events: MuteEvents<O>,
    pub(crate) core: Core,
}

pub(crate) struct Core {
    pipeline: Pipeline,
    clock: Clock,
    shared: Arc<Shared>,
    microphone: usize,
    rearming: bool,
    state: State,
    pub(crate) channels: Vec<Vec<i32>>,
    pub(crate) output: Output,
}

impl<O> Input<O>
where
    O: SimulatedSwitch,
{
    pub fn ul9(
        opener: O,
        polarity: Polarity,
        microphone: usize,
        policy: Policy,
        clock: Clock,
    ) -> Option<(Input<O>, Tap)> {
        let layout = Layout::ul9(Sku::Tlv320adc5140);
        if !acceptable(&policy) {
            return None;
        }
        let (core, tap) = Core::new(layout, microphone, policy, clock)?;
        Some((
            Self {
                events: MuteEvents::new(opener, polarity),
                core,
            },
            tap,
        ))
    }

    pub fn policy(&self) -> Policy {
        self.core.pipeline.gate().policy()
    }

    pub fn retention_frames(&self) -> usize {
        self.core.pipeline.microphone_delay_frames()
    }

    pub fn reference_offset(&self) -> usize {
        self.core.pipeline.reference_offset()
    }

    pub fn state(&self) -> State {
        self.core.state
    }

    pub fn events(&self) -> &[Event] {
        self.core.pipeline.gate().events()
    }

    pub fn events_dropped(&self) -> u64 {
        self.core.pipeline.gate().events_dropped()
    }

    pub fn closures(&self) -> u64 {
        self.core.pipeline.gate().closures()
    }

    pub fn xrun(&mut self) -> State {
        self.core.pipeline.xrun();
        self.core.close(Reason::Gate(Closed::Xrun))
    }

    pub fn fault(&mut self) -> State {
        self.core.doubt(Reason::Gate(Closed::Fault))
    }

    pub fn block(&mut self, block: &[Vec<i32>], captured: Captured) -> State {
        self.block_with(block, captured, |_| {})
    }

    pub fn block_with(
        &mut self,
        block: &[Vec<i32>],
        captured: Captured,
        released: impl FnOnce(&[f32]),
    ) -> State {
        self.core
            .process(block, captured, released, |pipeline, clock, shared| {
                let poll = self.events.poll_guarded(|| clock(), || shared.close());
                for reading in &poll.readings {
                    pipeline.observe(*reading);
                }
                let timestamp = match poll.readings.as_slice() {
                    [reading] if reading.reading == MuteReading::Unmuted => Some(reading.taken_ns),
                    _ => None,
                };
                Ok((poll.status, timestamp))
            })
    }
}

impl Core {
    pub(crate) fn new(
        layout: Layout,
        microphone: usize,
        policy: Policy,
        clock: Clock,
    ) -> Option<(Self, Tap)> {
        if microphone >= layout.mics().len() {
            return None;
        }
        let shared = Shared::new(&policy, Arc::clone(&clock));
        let selection = Selection {
            mics: &[microphone],
            refs: &[],
        };
        let mut pipeline = Pipeline::selecting(&layout, policy, false, selection)?;
        pipeline.limit_events(NonZeroUsize::new(EVENTS_KEPT)?);
        let core = Self {
            pipeline,
            clock,
            shared: Arc::clone(&shared),
            microphone,
            rearming: false,
            state: State::Closed(Reason::Gate(Closed::NoReading)),
            channels: Vec::new(),
            output: Output::default(),
        };
        Some((core, Tap(shared)))
    }

    pub(crate) fn process(
        &mut self,
        block: &[Vec<i32>],
        captured: Captured,
        released: impl FnOnce(&[f32]),
        observe: impl FnOnce(&mut Pipeline, &Clock, &Shared) -> Result<(Status, Option<u64>), Reason>,
    ) -> State {
        let mut output = take(&mut self.output);
        let state = wiped_after(&mut output, |output| {
            self.deliver(block, captured, released, observe, output)
        });
        self.output = output;
        state
    }

    fn deliver(
        &mut self,
        block: &[Vec<i32>],
        captured: Captured,
        released: impl FnOnce(&[f32]),
        observe: impl FnOnce(&mut Pipeline, &Clock, &Shared) -> Result<(Status, Option<u64>), Reason>,
        output: &mut Output,
    ) -> State {
        if let Some(rearm) = self.shared.take_rearm() {
            self.pipeline.fault();
            self.rearming = rearm == Rearm::SessionEnded;
        }
        let frames = block.first().map_or(0, Vec::len);
        if block.len() != UL9_CHANNELS || frames == 0 || block.iter().any(|c| c.len() != frames) {
            return self.doubt(Reason::Malformed);
        }
        if captured.mono_ns > (self.clock)() {
            return self.doubt(Reason::Clock);
        }
        let closures = self.pipeline.gate().closures();
        self.pipeline.anchor(Anchor {
            frame: self.pipeline.gate().frames() + frames as u64,
            mono_ns: captured.mono_ns,
            uncertainty_ns: captured.uncertainty_ns,
        });
        let (status, timestamp) = match observe(&mut self.pipeline, &self.clock, &self.shared) {
            Ok(value) => value,
            Err(reason) => return self.doubt(reason),
        };
        self.pipeline.process_into(block, output);
        let gate = self.pipeline.gate();
        let open = gate.is_open() && gate.closures() == closures;
        match gate.state() {
            Ok(()) if status != Status::Ok => self.doubt(Reason::Switch(status)),
            Ok(()) if !open => self.doubt(Reason::Gate(Closed::Fault)),
            Ok(()) => {
                let end_ns = captured.mono_ns.saturating_sub(captured.uncertainty_ns);
                let samples = &output.voice_mics[self.microphone];
                let Some(reading_ns) = timestamp else {
                    return self.doubt(Reason::Clock);
                };
                match self.shared.push(samples, end_ns, reading_ns) {
                    Pushed::Open => {
                        self.rearming = false;
                        released(samples);
                        if !self.shared.finish_release() {
                            return self.doubt(Reason::Clock);
                        }
                        self.state = State::Open;
                        self.state
                    }
                    Pushed::Rearm => {
                        self.state = State::Rearming;
                        self.state
                    }
                    Pushed::Stale => self.doubt(Reason::Clock),
                    Pushed::Overflow => self.doubt(Reason::Overflow),
                }
            }
            Err(Closed::Settling | Closed::RateUnqualified) if gate.closures() != closures => {
                self.close(Reason::Gate(Closed::Unsynced))
            }
            Err(Closed::Settling | Closed::RateUnqualified)
                if self.rearming && status == Status::Ok =>
            {
                self.shared.close();
                self.state = State::Rearming;
                self.state
            }
            Err(Closed::Unknown) if status != Status::Ok => self.close(Reason::Switch(status)),
            Err(closed) => self.close(Reason::Gate(closed)),
        }
    }

    pub(crate) fn doubt(&mut self, reason: Reason) -> State {
        let state = self.close(reason);
        self.pipeline.fault();
        state
    }

    fn close(&mut self, reason: Reason) -> State {
        self.shared.close();
        self.rearming = false;
        self.state = State::Closed(reason);
        self.state
    }
}

pub(crate) fn wiped_after<T>(output: &mut Output, run: impl FnOnce(&mut Output) -> T) -> T {
    let output = Wiped(output);
    run(output.0)
}

impl Drop for Core {
    fn drop(&mut self) {
        self.shared.close();
    }
}
