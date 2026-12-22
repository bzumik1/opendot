use std::{ops::RangeInclusive, time::Duration};

pub const HARD_CEILING_DBFS: f32 = -24.0;
pub const LOWEST_LEVEL_DBFS: f32 = -60.0;
pub const DEFAULT_LEVEL_DBFS: f32 = -36.0;
pub const CARRIER_MIN_HZ: u32 = 18_000;
pub const DEFAULT_CARRIER_HZ: u32 = 21_000;
pub const RAMP_RANGE: RangeInclusive<Duration> =
    Duration::from_millis(50)..=Duration::from_millis(1_000);
const HOLD_RANGE: RangeInclusive<Duration> = Duration::from_secs(1)..=Duration::from_secs(3_600);
const COOLDOWN_MAX: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    Hz48000,
    Hz96000,
}

impl Rate {
    pub const ALL: [Self; 2] = [Self::Hz48000, Self::Hz96000];

    pub const fn hz(self) -> u32 {
        match self {
            Self::Hz48000 => 48_000,
            Self::Hz96000 => 96_000,
        }
    }

    pub const fn carrier_max_hz(self) -> u32 {
        match self {
            Self::Hz48000 => 22_000,
            Self::Hz96000 => 40_000,
        }
    }

    pub fn frames(self, time: Duration) -> u64 {
        (time.as_secs_f64() * f64::from(self.hz())) as u64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Carrier,
    Level,
    Ramp,
    Hold,
    Cooldown,
}

impl Refusal {
    pub fn text(self) -> &'static str {
        match self {
            Self::Carrier => {
                "the carrier is outside 18 to 22 kHz at 48 kHz or 18 to 40 kHz at 96 kHz"
            }
            Self::Level => "the level is outside -60 to -24 dBFS",
            Self::Ramp => "the ramp is outside 50 to 1000 ms",
            Self::Hold => "the hold time is outside 1 to 3600 s",
            Self::Cooldown => "the cooldown is longer than 600 s",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub ramp: Duration,
    pub hold: Duration,
    pub cooldown: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            ramp: Duration::from_millis(200),
            hold: Duration::from_secs(60),
            cooldown: Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    rate: Rate,
    carrier_hz: u32,
    level_dbfs: f32,
    timing: Timing,
}

impl Config {
    pub fn new(
        rate: Rate,
        carrier_hz: u32,
        level_dbfs: f32,
        timing: Timing,
    ) -> Result<Self, Refusal> {
        if !(CARRIER_MIN_HZ..=rate.carrier_max_hz()).contains(&carrier_hz) {
            return Err(Refusal::Carrier);
        }
        if !(LOWEST_LEVEL_DBFS..=HARD_CEILING_DBFS).contains(&level_dbfs) {
            return Err(Refusal::Level);
        }
        if !RAMP_RANGE.contains(&timing.ramp) {
            return Err(Refusal::Ramp);
        }
        if !HOLD_RANGE.contains(&timing.hold) {
            return Err(Refusal::Hold);
        }
        if timing.cooldown > COOLDOWN_MAX {
            return Err(Refusal::Cooldown);
        }
        Ok(Self {
            rate,
            carrier_hz,
            level_dbfs,
            timing,
        })
    }

    pub fn standard(rate: Rate) -> Self {
        Self {
            rate,
            carrier_hz: DEFAULT_CARRIER_HZ,
            level_dbfs: DEFAULT_LEVEL_DBFS,
            timing: Timing::default(),
        }
    }

    pub fn rate(&self) -> Rate {
        self.rate
    }

    pub fn carrier_hz(&self) -> u32 {
        self.carrier_hz
    }

    pub fn level_dbfs(&self) -> f32 {
        self.level_dbfs
    }

    pub fn timing(&self) -> Timing {
        self.timing
    }
}

pub(crate) fn amplitude(dbfs: f32) -> f64 {
    10f64.powf(f64::from(dbfs) / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(rate: Rate, hz: u32, level: f32) -> Result<Config, Refusal> {
        Config::new(rate, hz, level, Timing::default())
    }

    #[test]
    fn only_near_ultrasonic_carriers_below_the_ceiling_are_accepted() {
        for rate in Rate::ALL {
            let top = rate.carrier_max_hz();
            for hz in [18_000, 19_000, 21_000, 22_000, top] {
                assert!(with(rate, hz, -36.0).is_ok());
            }
            for hz in [0, 1_000, 17_999, top + 1, u32::MAX] {
                assert_eq!(with(rate, hz, -36.0), Err(Refusal::Carrier));
            }
            for level in [-60.0, -36.0, -24.0] {
                assert!(with(rate, 21_000, level).is_ok());
            }
            for level in [
                -23.99,
                0.0,
                6.0,
                -60.1,
                f32::NAN,
                f32::INFINITY,
                -f32::INFINITY,
            ] {
                assert_eq!(with(rate, 21_000, level), Err(Refusal::Level));
            }
            assert_eq!(with(rate, 21_000, -36.0), Ok(Config::standard(rate)));
        }
    }

    #[test]
    fn times_outside_their_range_are_refused() {
        let refused = |change: fn(&mut Timing)| {
            let mut timing = Timing::default();
            change(&mut timing);
            Config::new(Rate::Hz96000, 21_000, -36.0, timing).unwrap_err()
        };
        assert_eq!(refused(|t| t.ramp = Duration::ZERO), Refusal::Ramp);
        assert_eq!(refused(|t| t.ramp = Duration::from_secs(2)), Refusal::Ramp);
        assert_eq!(refused(|t| t.hold = Duration::ZERO), Refusal::Hold);
        assert_eq!(refused(|t| t.hold = Duration::MAX), Refusal::Hold);
        assert_eq!(refused(|t| t.cooldown = Duration::MAX), Refusal::Cooldown);
    }
}
