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
    NonZeroWhileMuted {
        frame: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub open_hold: usize,
    pub max_reading_age: usize,
    pub assumed_switch_latency: usize,
    pub suspect_zero_run: usize,
    pub nonzero_while_muted: usize,
}

impl Policy {
    pub fn for_rate(rate: u32) -> Policy {
        let ms = |m: u32| (rate / 1000 * m) as usize;
        Policy {
            open_hold: ms(250),
            max_reading_age: ms(100),
            assumed_switch_latency: ms(70),
            suspect_zero_run: ms(50),
            nonzero_while_muted: ms(50),
        }
    }

    pub fn retention(&self) -> usize {
        self.max_reading_age + self.assumed_switch_latency
    }
}

#[derive(Clone, Debug)]
struct DelayLine {
    samples: Box<[i32]>,
    oldest: usize,
}

impl DelayLine {
    fn new(retention: usize) -> DelayLine {
        DelayLine {
            samples: vec![0; retention].into_boxed_slice(),
            oldest: 0,
        }
    }

    fn exchange(&mut self, input: i32) -> i32 {
        let Some(slot) = self.samples.get_mut(self.oldest) else {
            return input;
        };
        let delayed = std::mem::replace(slot, input);
        self.oldest += 1;
        if self.oldest == self.samples.len() {
            self.oldest = 0;
        }
        delayed
    }
}

#[derive(Clone, Debug)]
pub struct Gate {
    policy: Policy,
    mics: Vec<usize>,
    frame: u64,
    reading: MuteReading,
    reading_at: Option<u64>,
    unmuted_since: Option<u64>,
    open: bool,
    state: Result<(), Closed>,
    delay: Vec<DelayLine>,
    zero_run: usize,
    live_run: usize,
    suspect_reported: bool,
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
            .map(|_| DelayLine::new(policy.retention()))
            .collect();
        Gate {
            policy,
            mics,
            frame: 0,
            reading: MuteReading::Unknown,
            reading_at: None,
            unmuted_since: None,
            open: false,
            state: Err(Closed::NoReading),
            delay,
            zero_run: 0,
            live_run: 0,
            suspect_reported: false,
            nonzero_reported: false,
            events: Vec::new(),
            open_frames: 0,
            opened_at: 0,
            closures: 0,
        }
    }

    pub fn observe(&mut self, reading: MuteReading) {
        match reading {
            MuteReading::Unmuted => {
                if self.reading != MuteReading::Unmuted || self.unmuted_since.is_none() {
                    self.unmuted_since = Some(self.frame);
                    self.suspect_reported = false;
                }
            }
            MuteReading::Muted => {
                if self.reading != MuteReading::Muted {
                    self.nonzero_reported = false;
                    self.live_run = 0;
                }
                self.unmuted_since = None;
            }
            MuteReading::Unknown => self.unmuted_since = None,
        }
        self.reading = reading;
        self.reading_at = Some(self.frame);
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
        self.close(Closed::Fault);
        self.reading = MuteReading::Unknown;
        self.reading_at = None;
        self.unmuted_since = None;
        self.state = Err(Closed::Fault);
    }

    fn close(&mut self, reason: Closed) {
        self.wipe();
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

    fn wipe(&mut self) {
        for line in &mut self.delay {
            for sample in &mut line.samples {
                unsafe { std::ptr::write_volatile(sample, 0) };
            }
        }
        compiler_fence(SeqCst);
    }

    fn decide(&mut self) -> Result<(), Closed> {
        let Some(at) = self.reading_at else {
            self.unmuted_since = None;
            return Err(Closed::NoReading);
        };
        if self.frame - at >= self.policy.max_reading_age as u64 {
            self.unmuted_since = None;
            return Err(Closed::Stale);
        }
        match self.reading {
            MuteReading::Unknown => Err(Closed::Unknown),
            MuteReading::Muted => {
                if self.live_run >= self.policy.nonzero_while_muted && !self.nonzero_reported {
                    self.nonzero_reported = true;
                    self.events
                        .push(Event::NonZeroWhileMuted { frame: self.frame });
                }
                Err(Closed::Muted)
            }
            MuteReading::Unmuted => {
                if self.zero_run >= self.policy.suspect_zero_run {
                    self.unmuted_since = Some(self.frame);
                    if !self.suspect_reported {
                        self.suspect_reported = true;
                        self.events.push(Event::SuspectCut { frame: self.frame });
                    }
                    return Err(Closed::SuspectCut);
                }
                let since = self.unmuted_since.unwrap_or(self.frame);
                if self.frame - since < self.policy.open_hold as u64 {
                    Err(Closed::Settling)
                } else {
                    Ok(())
                }
            }
        }
    }

    #[allow(clippy::needless_range_loop)]
    pub fn process(&mut self, block: &mut [Vec<i32>]) {
        let n = self.mics.first().map_or(0, |&m| block[m].len());
        for i in 0..n {
            if self.mics.iter().all(|&m| block[m][i] == 0) {
                self.zero_run += 1;
                self.live_run = 0;
            } else {
                self.zero_run = 0;
                self.live_run += 1;
                self.suspect_reported = false;
            }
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
            for (line, &m) in self.delay.iter_mut().zip(&self.mics) {
                let input = if open { block[m][i] } else { 0 };
                let delayed = line.exchange(input);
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
