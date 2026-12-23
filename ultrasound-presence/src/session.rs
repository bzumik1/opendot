use crate::{Block, Carrier, Conditions, Config, Detector, Fault, Levels, Rate, Reading, check};
use std::time::Duration;

pub const UPDATE_LIMIT: Duration = Duration::from_millis(250);
pub const CAPTURE_LIMIT: Duration = Duration::from_millis(250);
pub const RESTART_DELAY: Duration = Duration::from_secs(2);
pub const NO_ECHO_RETRY: Duration = Duration::from_secs(60);
pub const MASKED_LIMIT: Duration = Duration::from_secs(20);
pub const ANSWER_LIMIT: Duration = Duration::from_secs(150);
const CAPTURE_WINDOW: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Blocked(Block),
    Waiting,
    Learning,
    NoEcho,
    Masked,
    Clear,
    Occupied,
}

impl Status {
    pub fn occupancy(self) -> Option<bool> {
        match self {
            Self::Clear => Some(false),
            Self::Occupied => Some(true),
            Self::Blocked(_) | Self::Waiting | Self::Learning | Self::NoEcho | Self::Masked => None,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Blocked(block) => block.text(),
            Self::Waiting => "Starting",
            Self::Learning => "Learning the room",
            Self::NoEcho => "The microphones do not hear the ultrasound",
            Self::Masked => "Too much noise near the ultrasound",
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
    now: Duration,
    updated: Duration,
    captured: Duration,
    since_update: u64,
    since_capture: u64,
    fault: Option<Fault>,
    wait: u64,
    masked: u64,
    unanswered: u64,
    rendered: u64,
    delivered: u64,
    starved: bool,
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
            now: Duration::ZERO,
            updated: Duration::ZERO,
            captured: Duration::ZERO,
            since_update: rate.frames(UPDATE_LIMIT),
            since_capture: rate.frames(CAPTURE_LIMIT),
            fault: None,
            wait: rate.frames(RESTART_DELAY),
            masked: 0,
            unanswered: 0,
            rendered: 0,
            delivered: 0,
            starved: false,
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

    fn tick(&mut self, now: Duration) {
        self.now = self.now.max(now);
        let age = |since: Duration| self.rate.frames(self.now.saturating_sub(since));
        self.since_update = self.since_update.max(age(self.updated));
        self.since_capture = self.since_capture.max(age(self.captured));
    }

    pub fn update(&mut self, now: Duration, conditions: &Conditions) {
        self.tick(now);
        self.updated = self.now;
        self.conditions = *conditions;
        self.since_update = 0;
        self.judge();
    }

    pub fn capture(&mut self, now: Duration, frames: &[[f32; C]]) {
        self.tick(now);
        if frames.is_empty() {
            self.judge();
            return;
        }
        self.captured = self.now;
        self.since_capture = 0;
        self.delivered = self.delivered.saturating_add(frames.len() as u64);
        let listening = self.wait == 0
            && matches!(
                self.status,
                Status::Learning | Status::Masked | Status::Clear | Status::Occupied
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

    pub fn render(&mut self, now: Duration, out: &mut [f32]) {
        self.tick(now);
        let mut rest = out;
        while !rest.is_empty() {
            self.judge();
            let count = (rest.len() as u64).min(self.until_change()).max(1) as usize;
            let (now, later) = rest.split_at_mut(count.min(rest.len()));
            self.carrier.render(now);
            let passed = now.len() as u64;
            self.since_update = self.since_update.saturating_add(passed);
            self.since_capture = self.since_capture.saturating_add(passed);
            if self.wait > 0 {
                self.wait = self.wait.saturating_sub(passed);
            } else {
                if self.status == Status::Masked {
                    self.masked = self.masked.saturating_add(passed);
                }
                self.unanswered = self.unanswered.saturating_add(passed);
            }
            self.weigh(passed);
            rest = later;
        }
        self.judge();
    }

    fn weigh(&mut self, passed: u64) {
        self.rendered += passed;
        if self.rendered >= self.rate.frames(CAPTURE_WINDOW) {
            self.starved = self.delivered.saturating_mul(2) < self.rendered;
            self.rendered = 0;
            self.delivered = 0;
        }
    }

    fn useless(&self) -> bool {
        self.masked >= self.rate.frames(MASKED_LIMIT)
            || self.unanswered >= self.rate.frames(ANSWER_LIMIT)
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
            self.rate.frames(MASKED_LIMIT).saturating_sub(self.masked),
            self.rate
                .frames(ANSWER_LIMIT)
                .saturating_sub(self.unanswered),
            self.rate.frames(CAPTURE_WINDOW) - self.rendered,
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
            _ if self.fault.is_some() || self.starved => Some(Block::CaptureFault),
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
            let pause = if self.wait == 0 && self.useless() {
                NO_ECHO_RETRY
            } else {
                RESTART_DELAY
            };
            self.wait = self.wait.max(self.rate.frames(pause));
            self.status = Status::Blocked(block);
            return;
        }
        self.status = match self.status {
            Status::Blocked(_) => Status::Waiting,
            _ if self.wait > 0 => self.status,
            Status::Waiting | Status::NoEcho => self.start(),
            Status::Learning | Status::Masked if self.useless() => {
                if self.carrier.silent() {
                    self.start()
                } else {
                    self.rest(Status::Masked)
                }
            }
            Status::Learning | Status::Masked | Status::Clear | Status::Occupied => {
                match self.detector.reading() {
                    Reading::Learning => Status::Learning,
                    Reading::Masked => Status::Masked,
                    Reading::Clear => Status::Clear,
                    Reading::Occupied => Status::Occupied,
                    Reading::NoEcho => {
                        self.masked = 0;
                        self.unanswered = 0;
                        self.rest(Status::NoEcho)
                    }
                }
            }
        };
        if self.status.occupancy().is_some() {
            self.masked = 0;
            self.unanswered = 0;
        }
    }

    fn start(&mut self) -> Status {
        if self.useless() {
            self.masked = 0;
            self.unanswered = 0;
        }
        self.detector.reset();
        self.carrier.start();
        Status::Learning
    }

    fn rest(&mut self, status: Status) -> Status {
        self.carrier.release();
        self.wait = self.rate.frames(NO_ECHO_RETRY);
        status
    }
}
