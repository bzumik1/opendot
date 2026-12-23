use crate::config::{Config, HARD_CEILING_DBFS, amplitude};
use std::f64::consts::{PI, TAU};

#[derive(Clone, Debug)]
pub struct Carrier {
    level: f64,
    ceiling: f32,
    step: f64,
    phase: f64,
    ramp: u32,
    at: u32,
    on: bool,
}

impl Carrier {
    pub fn new(config: &Config) -> Self {
        let rate = config.rate();
        Self {
            level: amplitude(config.level_dbfs()),
            ceiling: amplitude(HARD_CEILING_DBFS) as f32,
            step: TAU * f64::from(config.carrier_hz()) / f64::from(rate.hz()),
            phase: 0.0,
            ramp: rate.frames(config.timing().ramp).max(1) as u32,
            at: 0,
            on: false,
        }
    }

    pub fn start(&mut self) {
        self.on = true;
    }

    pub fn release(&mut self) {
        self.on = false;
    }

    pub fn cut(&mut self) {
        self.on = false;
        self.at = 0;
        self.phase = 0.0;
    }

    pub fn silent(&self) -> bool {
        !self.on && self.at == 0
    }

    pub fn steady(&self) -> bool {
        self.on && self.at == self.ramp
    }

    pub fn render(&mut self, out: &mut [f32]) {
        for sample in out {
            *sample = self.sample();
        }
    }

    fn sample(&mut self) -> f32 {
        if self.silent() {
            self.phase = 0.0;
            return 0.0;
        }
        let gain = if self.at == self.ramp {
            1.0
        } else {
            0.5 - 0.5 * (PI * f64::from(self.at) / f64::from(self.ramp)).cos()
        };
        self.at = if self.on {
            (self.at + 1).min(self.ramp)
        } else {
            self.at - 1
        };
        let value = (self.level * gain * self.phase.sin()) as f32;
        self.phase += self.step;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        bounded(value, self.ceiling)
    }
}

fn bounded(value: f32, ceiling: f32) -> f32 {
    if value.is_normal() {
        value.clamp(-ceiling, ceiling)
    } else {
        0.0
    }
}

pub fn to_s16(sample: f32) -> i16 {
    let ceiling = amplitude(HARD_CEILING_DBFS) as f32;
    (bounded(sample, ceiling) * 32_767.0).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_value_never_leaves_the_last_step() {
        let ceiling = amplitude(HARD_CEILING_DBFS) as f32;
        for bad in [
            f32::NAN,
            f32::INFINITY,
            -f32::INFINITY,
            1.0e-40,
            -1.0e-40,
            -0.0,
        ] {
            assert_eq!(bounded(bad, ceiling).to_bits(), 0);
            assert_eq!(to_s16(bad), 0);
        }
        assert_eq!(bounded(1.0, ceiling), ceiling);
        assert_eq!(bounded(-9.0, ceiling), -ceiling);
        assert_eq!(to_s16(1.0), 2_067);
        assert_eq!(to_s16(-1.0), -2_067);
    }
}
