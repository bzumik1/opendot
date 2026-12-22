use crate::{Block, Carrier, Conditions, Config, Detector, Fault, Levels, Rate, Reading, check};
use std::time::Duration;

pub const UPDATE_LIMIT: Duration = Duration::from_millis(250);
pub const CAPTURE_LIMIT: Duration = Duration::from_millis(250);
pub const RESTART_DELAY: Duration = Duration::from_secs(2);
pub const NO_ECHO_RETRY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Blocked(Block),
    Waiting,
    Learning,
    NoEcho,
    Clear,
    Occupied,
}

impl Status {
    pub fn occupancy(self) -> Option<bool> {
        match self {
            Self::Clear => Some(false),
            Self::Occupied => Some(true),
            Self::Blocked(_) | Self::Waiting | Self::Learning | Self::NoEcho => None,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Blocked(block) => block.text(),
            Self::Waiting => "Starting",
            Self::Learning => "Learning the room",
            Self::NoEcho => "The microphones do not hear the ultrasound",
            Self::Clear | Self::Occupied => "Ready",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Session<const C: usize> {
    rate: Rate,
    carrier: Carrier,
    detector: Detector<C>,
    conditions: Conditions,
    since_update: u64,
    since_capture: u64,
    fault: Option<Fault>,
    wait: u64,
    status: Status,
}

impl<const C: usize> Session<C> {
    pub fn new(config: &Config) -> Self {
        let rate = config.rate();
        Self {
            rate,
            carrier: Carrier::new(config),
            detector: Detector::new(config),
            conditions: Conditions::default(),
            since_update: rate.frames(UPDATE_LIMIT),
            since_capture: rate.frames(CAPTURE_LIMIT),
            fault: None,
            wait: rate.frames(RESTART_DELAY),
            status: Status::Blocked(Block::Stale),
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn levels(&self) -> &[Levels; C] {
        self.detector.levels()
    }

    pub fn silent(&self) -> bool {
        self.carrier.silent()
    }

    pub fn update(&mut self, conditions: &Conditions) {
        self.conditions = *conditions;
        self.since_update = 0;
        self.judge();
    }

    pub fn capture(&mut self, frames: &[[f32; C]]) {
        if frames.is_empty() {
            return;
        }
        self.since_capture = 0;
        let listening = matches!(
            self.status,
            Status::Learning | Status::Clear | Status::Occupied
        );
        let mut fault = None;
        for frame in frames {
            let result = if listening && fault.is_none() && self.carrier.steady() {
                self.detector.push(frame).map(|_| ())
            } else {
                self.detector.inspect(frame)
            };
            if let Err(found) = result {
                fault = Some(found);
            }
        }
        self.fault = fault;
        self.judge();
    }

    pub fn render(&mut self, out: &mut [f32]) {
        let mut rest = out;
        while !rest.is_empty() {
            self.judge();
            let count = (rest.len() as u64).min(self.until_change()).max(1) as usize;
            let (now, later) = rest.split_at_mut(count.min(rest.len()));
            self.carrier.render(now);
            let passed = now.len() as u64;
            self.since_update = self.since_update.saturating_add(passed);
            self.since_capture = self.since_capture.saturating_add(passed);
            if matches!(self.status, Status::Waiting | Status::NoEcho) {
                self.wait = self.wait.saturating_sub(passed);
            }
            rest = later;
        }
        self.judge();
    }

    fn until_change(&self) -> u64 {
        let mut next = u64::MAX;
        for left in [
            self.rate
                .frames(UPDATE_LIMIT)
                .saturating_sub(self.since_update),
            self.rate
                .frames(CAPTURE_LIMIT)
                .saturating_sub(self.since_capture),
            self.wait,
        ] {
            if left > 0 {
                next = next.min(left);
            }
        }
        next
    }

    fn block(&self) -> Option<Block> {
        if self.since_update >= self.rate.frames(UPDATE_LIMIT) {
            return Some(Block::Stale);
        }
        match check(&self.conditions) {
            Some(block) if !block.gentle() => Some(block),
            _ if self.fault.is_some() => Some(Block::CaptureFault),
            _ if self.since_capture >= self.rate.frames(CAPTURE_LIMIT) => Some(Block::CaptureFault),
            other => other,
        }
    }

    fn judge(&mut self) {
        if let Some(block) = self.block() {
            if block.gentle() {
                self.carrier.release();
            } else {
                self.carrier.cut();
            }
            if !matches!(self.status, Status::Blocked(_)) {
                self.detector.reset();
            }
            self.wait = self.rate.frames(RESTART_DELAY);
            self.status = Status::Blocked(block);
            return;
        }
        self.status = match self.status {
            Status::Blocked(_) => Status::Waiting,
            Status::Waiting | Status::NoEcho if self.wait > 0 => self.status,
            Status::Waiting | Status::NoEcho => {
                self.detector.reset();
                self.carrier.start();
                Status::Learning
            }
            Status::Learning | Status::Clear | Status::Occupied => match self.detector.reading() {
                Reading::Learning => Status::Learning,
                Reading::Clear => Status::Clear,
                Reading::Occupied => Status::Occupied,
                Reading::NoEcho => {
                    self.carrier.release();
                    self.wait = self.rate.frames(NO_ECHO_RETRY);
                    Status::NoEcho
                }
            },
        };
    }
}
