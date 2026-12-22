use crate::{
    hum::{self, Hum},
    impulse::{self, Impulses},
    input::{Capture, Error, Layout},
    level::{self, Clipping},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Channel {
    pub number: u16,
    pub silent: bool,
    pub dc: f64,
    pub peak: f64,
    pub level: f64,
    pub noise_floor: f64,
    pub a_weighted: f64,
    pub clipping: Clipping,
    pub hum: [Hum; 2],
    pub impulses: Impulses,
}

impl Channel {
    pub fn measure(number: u16, mut samples: Vec<f64>, layout: Layout) -> Self {
        let peak = samples.iter().fold(0f64, |peak, x| peak.max(x.abs()));
        let clipping = level::clipping(&samples, layout.format.clips_at());
        let dc = level::remove_mean(&mut samples);
        let silent = peak == 0.0;
        Self {
            number,
            silent,
            dc,
            peak,
            level: level::power(&samples),
            noise_floor: level::quiet_power(&samples, layout.rate),
            a_weighted: level::a_weighted_quiet_power(&samples, layout.rate),
            clipping,
            hum: hum::measure(&samples, layout.rate),
            impulses: impulse::measure(&samples, layout.rate),
        }
    }

    pub fn noise_floor_dbfs(&self) -> Option<f64> {
        level::dbfs(self.noise_floor)
    }

    pub fn a_weighted_dbfs(&self) -> Option<f64> {
        level::dbfs(self.a_weighted)
    }

    pub fn estimated_dba(&self, sensitivity: Option<f64>) -> Option<f64> {
        Some(self.a_weighted_dbfs()? - sensitivity? + level::CALIBRATOR_DB)
    }
}

pub fn channels(capture: &Capture, only: Option<u16>) -> Result<Vec<Channel>, Error> {
    let numbers = match only {
        Some(number) => number..=number,
        None => 0..=capture.layout.channels.saturating_sub(1),
    };
    numbers
        .map(|number| {
            capture
                .channel(number)
                .map(|samples| Channel::measure(number, samples, capture.layout))
        })
        .collect()
}
