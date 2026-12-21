use micprobe::mute::MuteReading;
use micprobe::mute_events::Poll;
use micprobe::mute_sensor::Status;

#[cfg(test)]
mod tests;

const GPIO_KEYS: &str = "gpio-keys";
const MIN_INITIAL_STABLE: u32 = 5;
const MIN_FINAL_STABLE: u32 = 3;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Initial,
    FirstTap,
    BetweenTaps,
    SecondTap,
    Finished,
}

#[derive(Default)]
pub struct PressGate {
    phase: Phase,
    started: bool,
    initial: bool,
    level: bool,
    stable: u32,
    edge_seen: bool,
}

impl PressGate {
    pub fn accepts(&mut self, opens: u64, name: Option<&str>, poll: &Poll) -> bool {
        let Some(raw) = poll.raw else {
            return false;
        };
        let one_unknown = matches!(
            poll.readings.as_slice(),
            [only] if only.reading == MuteReading::Unknown
        );
        if opens != 1 || name != Some(GPIO_KEYS) || !one_unknown {
            return false;
        }
        if !self.started {
            self.started = true;
            return self.first_poll(raw, poll);
        }
        match poll.status {
            Status::PolarityUnverified => self.stable_poll(raw, poll),
            Status::Changed => self.changed_poll(raw, poll),
            _ => false,
        }
    }

    pub fn complete(&self) -> bool {
        self.phase == Phase::Finished
            && self.stable >= MIN_FINAL_STABLE
            && self.level == self.initial
    }

    fn first_poll(&mut self, raw: bool, poll: &Poll) -> bool {
        if poll.status != Status::Verifying || !poll.edges.is_empty() {
            return false;
        }
        self.initial = raw;
        self.level = raw;
        self.stable = 1;
        true
    }

    fn stable_poll(&mut self, raw: bool, poll: &Poll) -> bool {
        if !poll.edges.is_empty() || raw != self.level {
            return false;
        }
        match self.phase {
            Phase::Initial | Phase::BetweenTaps | Phase::Finished => self.stable += 1,
            Phase::FirstTap | Phase::SecondTap => {
                if !self.edge_seen {
                    return false;
                }
                self.phase = if self.phase == Phase::FirstTap {
                    Phase::BetweenTaps
                } else {
                    Phase::Finished
                };
                self.stable = 1;
            }
        }
        true
    }

    fn changed_poll(&mut self, raw: bool, poll: &Poll) -> bool {
        let starting = match self.phase {
            Phase::Initial if self.stable >= MIN_INITIAL_STABLE => {
                self.phase = Phase::FirstTap;
                true
            }
            Phase::BetweenTaps => {
                self.phase = Phase::SecondTap;
                true
            }
            Phase::FirstTap | Phase::SecondTap => false,
            Phase::Initial | Phase::Finished => return false,
        };
        if starting {
            self.edge_seen = false;
            self.stable = 0;
        }
        for edge in &poll.edges {
            if self.edge_seen || edge.raw == self.level {
                return false;
            }
            self.level = edge.raw;
            self.edge_seen = true;
        }
        raw == self.level
    }
}
