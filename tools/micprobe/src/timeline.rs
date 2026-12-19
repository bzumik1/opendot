use crate::mute::MuteReading;
use std::time::Instant;

const NS: i128 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedReading {
    pub reading: MuteReading,
    pub taken_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub frame: u64,
    pub mono_ns: u64,
    pub uncertainty_ns: u64,
}

impl Anchor {
    pub fn nominal(frame: u64, rate: u32) -> Anchor {
        Anchor {
            frame,
            mono_ns: (i128::from(frame) * NS / i128::from(rate.max(1))) as u64,
            uncertainty_ns: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Monotonic(Instant);

impl Monotonic {
    pub fn start() -> Monotonic {
        Monotonic(Instant::now())
    }

    pub fn now_ns(&self) -> u64 {
        self.0.elapsed().as_nanos() as u64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSpan {
    pub earliest: i128,
    pub latest: i128,
}

#[derive(Clone, Debug)]
pub struct AudioClock {
    rate: u32,
    max_error: usize,
    anchor: Option<Anchor>,
    interrupted: bool,
    not_before_ns: u64,
}

impl AudioClock {
    pub fn new(rate: u32, max_error: usize) -> AudioClock {
        AudioClock {
            rate,
            max_error,
            anchor: None,
            interrupted: false,
            not_before_ns: 0,
        }
    }

    pub fn lose(&mut self) {
        self.anchor = None;
        self.interrupted = true;
    }

    #[must_use]
    pub fn set(&mut self, a: Anchor) -> bool {
        let limit = self.max_error as i128 * NS;
        if i128::from(a.uncertainty_ns) * i128::from(self.rate) > limit {
            self.lose();
            return false;
        }
        let continuous = self.anchor.is_none_or(|p| {
            let frames = (i128::from(a.frame) - i128::from(p.frame)) * NS;
            let elapsed = (i128::from(a.mono_ns) - i128::from(p.mono_ns)) * i128::from(self.rate);
            a.frame >= p.frame && a.mono_ns >= p.mono_ns && (frames - elapsed).abs() <= limit
        });
        if self.interrupted || !continuous {
            self.not_before_ns = a.mono_ns;
        }
        self.interrupted = false;
        self.anchor = Some(a);
        continuous
    }

    pub fn covers(&self, frame: u64) -> bool {
        self.anchor.is_some_and(|a| frame < a.frame)
    }

    pub fn locate(&self, taken_ns: u64) -> Option<FrameSpan> {
        let a = self.anchor?;
        if taken_ns < self.not_before_ns {
            return None;
        }
        let rate = i128::from(self.rate);
        let offset = (i128::from(taken_ns) - i128::from(a.mono_ns)) * rate;
        let error = i128::from(a.uncertainty_ns) * rate;
        Some(FrameSpan {
            earliest: i128::from(a.frame) + (offset - error).div_euclid(NS),
            latest: i128::from(a.frame) - (-(offset + error)).div_euclid(NS),
        })
    }
}
