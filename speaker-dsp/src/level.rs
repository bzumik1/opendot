use std::ops::RangeInclusive;

pub const FLAT_CEILING_DBFS: i32 = -31;
const RANGE: RangeInclusive<i32> = -60..=-12;
const GAIN_ONE: i64 = 1 << 16;

pub fn amplitude(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

pub fn decibels(amplitude: f64) -> f64 {
    20.0 * amplitude.log10()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ceiling {
    dbfs: i32,
    limit: i16,
}

impl Ceiling {
    pub fn new(dbfs: i32) -> Option<Self> {
        RANGE.contains(&dbfs).then(|| Self::within(dbfs))
    }

    fn within(dbfs: i32) -> Self {
        let gain = (GAIN_ONE as f64 * amplitude(f64::from(dbfs))).floor() as i64;
        let limit = (i64::from(i16::MAX) * gain / GAIN_ONE) as i16;
        Self { dbfs, limit }
    }

    pub fn at_most(self, dbfs: i32) -> Self {
        if self.dbfs <= dbfs {
            self
        } else {
            Self::within(dbfs.max(*RANGE.start()))
        }
    }

    pub fn dbfs(self) -> i32 {
        self.dbfs
    }

    pub fn limit(self) -> i16 {
        self.limit
    }

    pub fn holds(self, pcm: &[i16]) -> bool {
        pcm.iter()
            .all(|sample| sample.unsigned_abs() <= self.limit.unsigned_abs())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Ramp {
    value: f64,
    target: f64,
    step: f64,
}

impl Ramp {
    pub fn new(value: f64, frames: usize) -> Self {
        Self {
            value,
            target: value,
            step: 1.0 / frames.max(1) as f64,
        }
    }

    pub fn follow(&mut self, target: f64) {
        self.target = target;
    }

    pub fn jump(&mut self, target: f64) {
        self.target = target;
        self.value = target;
    }

    #[inline]
    pub fn advance(&mut self) -> f64 {
        if self.value < self.target {
            self.value = (self.value + self.step).min(self.target);
        } else if self.value > self.target {
            self.value = (self.value - self.step).max(self.target);
        }
        self.value
    }

    pub fn sound(&self) -> bool {
        self.value.is_finite() && self.target.is_finite()
    }

    #[cfg(test)]
    pub fn poison(&mut self) {
        self.value = f64::NAN;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceiling_matches_the_agent_scale() {
        for dbfs in RANGE {
            let ceiling = Ceiling::new(dbfs).unwrap();
            let gain = (65_536.0 * 10f64.powf(f64::from(dbfs) / 20.0)).floor() as i64;
            assert_eq!(i64::from(ceiling.limit()), 32_767 * gain / 65_536);
            assert!(f64::from(ceiling.limit()) / 32_768.0 <= amplitude(f64::from(dbfs)));
            assert!(ceiling.holds(&[ceiling.limit(), -ceiling.limit(), 0]));
            assert!(!ceiling.holds(&[ceiling.limit() + 1]));
            assert!(!ceiling.holds(&[-ceiling.limit() - 1]));
            assert!(!ceiling.holds(&[i16::MIN]));
        }
        for dbfs in [i32::MIN, -61, -11, 0, 1, i32::MAX] {
            assert_eq!(Ceiling::new(dbfs), None);
        }
    }

    #[test]
    fn at_most_only_lowers() {
        let loud = Ceiling::new(-12).unwrap();
        let quiet = Ceiling::new(-50).unwrap();
        assert_eq!(loud.at_most(FLAT_CEILING_DBFS).dbfs(), -31);
        assert_eq!(quiet.at_most(FLAT_CEILING_DBFS), quiet);
        assert_eq!(loud.at_most(i32::MIN).dbfs(), -60);
    }

    #[test]
    fn ramp_reaches_its_target_exactly() {
        let mut ramp = Ramp::new(1.0, 7);
        ramp.follow(0.0);
        for _ in 0..8 {
            assert!((0.0..=1.0).contains(&ramp.advance()));
        }
        assert_eq!(ramp.advance(), 0.0);
        ramp.follow(0.3);
        for _ in 0..8 {
            ramp.advance();
        }
        assert_eq!(ramp.advance(), 0.3);
    }
}
