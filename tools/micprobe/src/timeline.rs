use crate::mute::MuteReading;

const NS: i128 = 1_000_000_000;
const PPM: i128 = 1_000_000;
const FRAME: i128 = NS * PPM;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSpan {
    pub earliest: i128,
    pub latest: i128,
}

#[derive(Clone, Copy, Debug)]
struct Track {
    origin: Anchor,
    newest: Anchor,
    low: i128,
    high: i128,
    qualified: bool,
}

#[derive(Clone, Debug)]
pub struct AudioClock {
    rate: u32,
    max_error: usize,
    max_rate_error_ppm: u32,
    track: Option<Track>,
    interrupted: bool,
    not_before_ns: u64,
}

impl AudioClock {
    pub fn new(rate: u32, max_error: usize, max_rate_error_ppm: u32) -> AudioClock {
        AudioClock {
            rate,
            max_error,
            max_rate_error_ppm,
            track: None,
            interrupted: false,
            not_before_ns: 0,
        }
    }

    pub fn lose(&mut self) {
        self.track = None;
        self.interrupted = true;
    }

    fn nominal(&self, ns: i128) -> i128 {
        ns * i128::from(self.rate) * PPM
    }

    fn drift(&self, ns: i128) -> i128 {
        ns.abs() * i128::from(self.rate) * i128::from(self.max_rate_error_ppm)
    }

    fn tolerance(&self, a: Anchor) -> i128 {
        self.nominal(i128::from(a.uncertainty_ns)) + FRAME
    }

    fn start(&self, a: Anchor) -> Track {
        let at = i128::from(a.frame) * FRAME;
        let tolerance = self.tolerance(a);
        Track {
            origin: a,
            newest: a,
            low: at - tolerance,
            high: at + tolerance,
            qualified: false,
        }
    }

    fn extend(&self, track: &Track, a: Anchor) -> Option<Track> {
        let previous = track.newest;
        if a.frame < previous.frame || a.mono_ns < previous.mono_ns {
            return None;
        }
        let elapsed = i128::from(a.mono_ns - previous.mono_ns);
        let step = i128::from(a.frame - previous.frame) * FRAME - self.nominal(elapsed);
        if step.abs() > self.max_error as i128 * FRAME {
            return None;
        }
        let fresh = self.start(a);
        let low = fresh
            .low
            .max(track.low + self.nominal(elapsed) - self.drift(elapsed));
        let high = fresh
            .high
            .min(track.high + self.nominal(elapsed) + self.drift(elapsed));
        if low > high {
            return None;
        }
        let baseline = i128::from(a.mono_ns - track.origin.mono_ns);
        let deviation = i128::from(a.frame - track.origin.frame) * FRAME - self.nominal(baseline);
        let unsure = self.tolerance(a) + self.tolerance(track.origin);
        Some(Track {
            origin: track.origin,
            newest: a,
            low,
            high,
            qualified: track.qualified || deviation.abs() + unsure <= self.drift(baseline),
        })
    }

    #[must_use]
    pub fn set(&mut self, a: Anchor) -> bool {
        let limit = self.max_error as i128 * FRAME;
        if self.nominal(i128::from(a.uncertainty_ns)) > limit {
            self.lose();
            return false;
        }
        let extended = match &self.track {
            None => Some(self.start(a)),
            Some(track) => self.extend(track, a),
        };
        if self.interrupted || extended.is_none() {
            self.not_before_ns = a.mono_ns;
        }
        self.interrupted = false;
        self.track = Some(extended.unwrap_or_else(|| self.start(a)));
        extended.is_some()
    }

    pub fn qualified(&self) -> bool {
        self.track.is_some_and(|t| t.qualified)
    }

    pub fn covers(&self, frame: u64) -> bool {
        self.track.is_some_and(|t| frame < t.newest.frame)
    }

    pub fn covered_until(&self) -> Option<u64> {
        self.track.map(|t| t.newest.frame)
    }

    pub fn locate(&self, taken_ns: u64) -> Option<FrameSpan> {
        let a = self.track?.newest;
        if taken_ns < self.not_before_ns {
            return None;
        }
        let away = i128::from(taken_ns) - i128::from(a.mono_ns);
        let offset = self.nominal(away);
        let error = self.nominal(i128::from(a.uncertainty_ns)) + self.drift(away);
        Some(FrameSpan {
            earliest: i128::from(a.frame) + (offset - error).div_euclid(FRAME),
            latest: i128::from(a.frame) - (-(offset + error)).div_euclid(FRAME),
        })
    }
}
