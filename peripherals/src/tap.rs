use crate::{Error, Result};
use std::time::Duration;

const MID_ZONE: Duration = Duration::from_secs(1);

pub type Vector = [f64; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tap {
    Single,
    Double,
}

impl Tap {
    pub const ALL: [Tap; 2] = [Tap::Single, Tap::Double];

    pub fn name(self) -> &'static str {
        match self {
            Tap::Single => "single",
            Tap::Double => "double",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub threshold: f64,
    pub release: f64,
    pub jerk: f64,
    pub max_pulse: Duration,
    pub refractory: Duration,
    pub double_window: Duration,
    pub quiet_step: f64,
    pub quiet: Duration,
    pub max_gap: Duration,
    pub baseline: Duration,
    pub movement_hold: Duration,
}

const DEFAULT: Config = Config {
    threshold: 2.5,
    release: 1.0,
    jerk: 1.5,
    max_pulse: Duration::from_millis(150),
    refractory: Duration::from_millis(100),
    double_window: Duration::from_millis(500),
    quiet_step: 0.4,
    quiet: Duration::from_millis(500),
    max_gap: Duration::from_millis(200),
    baseline: Duration::from_secs(1),
    movement_hold: Duration::from_secs(5),
};

impl Default for Config {
    fn default() -> Self {
        DEFAULT
    }
}

impl Config {
    fn check(&self) -> Result<()> {
        let levels = [self.threshold, self.release, self.jerk, self.quiet_step];
        let reason = if levels.iter().any(|v| !v.is_finite() || *v <= 0.0) {
            "the levels must be positive"
        } else if self.release >= self.threshold {
            "release must be below threshold"
        } else if [self.max_pulse, self.max_gap, self.baseline].contains(&Duration::ZERO) {
            "max_pulse, max_gap and baseline must not be zero"
        } else if self.max_pulse.saturating_add(self.refractory) >= self.double_window {
            "double_window must be longer than max_pulse and refractory together"
        } else {
            return Ok(());
        };
        Err(Error::invalid("tap settings", reason))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Settling {
        since: Duration,
        moving: bool,
    },
    Idle {
        baseline: Vector,
        above: Option<Duration>,
    },
    Pulse {
        baseline: Vector,
        since: Duration,
    },
    Refractory {
        baseline: Vector,
        until: Duration,
    },
}

pub struct Detector {
    config: Config,
    last: Option<(Duration, Vector)>,
    phase: Phase,
    pulses: u32,
    pulsed: Duration,
    moved: Option<Duration>,
}

impl Default for Detector {
    fn default() -> Self {
        Detector::with(DEFAULT)
    }
}

fn largest(a: &Vector, b: &Vector) -> f64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max)
}

impl Detector {
    fn with(config: Config) -> Self {
        Detector {
            config,
            last: None,
            phase: Phase::Settling {
                since: Duration::ZERO,
                moving: false,
            },
            pulses: 0,
            pulsed: Duration::ZERO,
            moved: None,
        }
    }

    pub fn new(config: Config) -> Result<Self> {
        config.check()?;
        Ok(Detector::with(config))
    }

    pub fn ready(&self) -> bool {
        !matches!(self.phase, Phase::Settling { .. })
    }

    pub fn moving(&self) -> bool {
        let Some((now, _)) = self.last else {
            return false;
        };
        self.moved
            .is_some_and(|at| now.saturating_sub(at) < self.config.movement_hold)
    }

    fn settle(&mut self, at: Duration, moving: bool) {
        self.pulses = 0;
        if moving {
            self.moved = Some(at);
        }
        self.phase = Phase::Settling { since: at, moving };
    }

    fn close(&mut self, at: Duration) -> Option<Tap> {
        if self.pulses == 0 || at.saturating_sub(self.pulsed) < self.config.double_window {
            return None;
        }
        match std::mem::take(&mut self.pulses) {
            1 => Some(Tap::Single),
            2 => Some(Tap::Double),
            _ => None,
        }
    }

    fn idle(
        &mut self,
        at: Duration,
        acceleration: Vector,
        baseline: Vector,
        above: Option<Duration>,
        step: f64,
        elapsed: Duration,
    ) -> Option<Tap> {
        let config = self.config;
        let tap = self.close(at);
        let deviation = largest(&acceleration, &baseline);
        if deviation > config.threshold {
            if step > config.jerk && self.pulses < 2 {
                self.pulses += 1;
                self.pulsed = at;
                self.phase = Phase::Pulse {
                    baseline,
                    since: at,
                };
            } else {
                self.settle(at, true);
            }
            return tap;
        }
        self.phase = if deviation >= config.release {
            let since = above.unwrap_or(at);
            if at - since > MID_ZONE {
                Phase::Idle {
                    baseline: acceleration,
                    above: None,
                }
            } else {
                Phase::Idle {
                    baseline,
                    above: Some(since),
                }
            }
        } else if self.pulses == 0 {
            let dt = elapsed.as_secs_f64();
            let gain = 1.0 - (-dt / config.baseline.as_secs_f64()).exp();
            let mut baseline = baseline;
            for (b, a) in baseline.iter_mut().zip(acceleration) {
                *b += gain * (a - *b);
            }
            Phase::Idle {
                baseline,
                above: None,
            }
        } else {
            Phase::Idle {
                baseline,
                above: None,
            }
        };
        tap
    }

    pub fn update(&mut self, at: Duration, acceleration: Vector) -> Option<Tap> {
        if !acceleration.iter().all(|a| a.is_finite()) {
            self.last = None;
            self.settle(at, false);
            return None;
        }
        let Some((before, previous)) = self.last.replace((at, acceleration)) else {
            self.settle(at, false);
            return None;
        };
        if at <= before || at - before > self.config.max_gap {
            if at <= before {
                self.moved = None;
            }
            self.settle(at, false);
            return None;
        }
        let config = self.config;
        let step = largest(&acceleration, &previous);
        match self.phase {
            Phase::Settling { since, moving } => {
                if step >= config.quiet_step {
                    self.settle(at, moving || step > config.jerk);
                } else if at - since >= config.quiet {
                    self.phase = Phase::Idle {
                        baseline: acceleration,
                        above: None,
                    };
                }
                None
            }
            Phase::Idle { baseline, above } => {
                self.idle(at, acceleration, baseline, above, step, at - before)
            }
            Phase::Pulse { baseline, since } => {
                if largest(&acceleration, &baseline) < config.release {
                    self.phase = Phase::Refractory {
                        baseline,
                        until: at.saturating_add(config.refractory),
                    };
                } else if at - since > config.max_pulse {
                    self.settle(at, true);
                }
                None
            }
            Phase::Refractory { baseline, until } => {
                if at < until {
                    return None;
                }
                if largest(&acceleration, &baseline) >= config.release
                    && largest(&previous, &baseline) >= config.release
                {
                    self.settle(at, true);
                    return None;
                }
                self.idle(at, acceleration, baseline, None, step, at - before)
            }
        }
    }
}
