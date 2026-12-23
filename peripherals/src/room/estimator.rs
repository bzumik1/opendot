use super::{calibration::Calibration, sensors::Snapshot};
use crate::{Error, Result};
use std::{ops::RangeInclusive, time::Duration};

const MAX_GAP: f64 = 900.0;
const ROOM_RANGE: RangeInclusive<f64> = -20.0..=60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    WarmingUp,
    LoadSettling,
    Settled,
    LoadUnknown,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::WarmingUp => "warming_up",
            State::LoadSettling => "load_settling",
            State::Settled => "settled",
            State::LoadUnknown => "load_unknown",
        }
    }
}

pub struct Input<'a> {
    pub snapshot: &'a Snapshot,
    pub elapsed: Duration,
    pub uptime: Duration,
    pub loaded: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    pub weighted: f64,
    pub room: f64,
    pub state: State,
    pub calibrated: bool,
}

impl Estimate {
    pub fn trustworthy(&self) -> bool {
        self.calibrated && self.state == State::Settled
    }
}

pub struct Estimator {
    calibration: Calibration,
    filtered: Option<Vec<f64>>,
    room: Option<f64>,
    since_load: Option<f64>,
    started: bool,
}

fn gain(elapsed: f64, time_constant: f64) -> f64 {
    if time_constant <= 0.0 {
        1.0
    } else {
        1.0 - (-elapsed / time_constant).exp()
    }
}

impl Estimator {
    pub fn new(calibration: Calibration) -> Self {
        Estimator {
            calibration,
            filtered: None,
            room: None,
            since_load: None,
            started: false,
        }
    }

    pub fn calibration(&self) -> &Calibration {
        &self.calibration
    }

    fn reset(&mut self) {
        self.filtered = None;
        self.room = None;
    }

    pub fn update(&mut self, input: &Input) -> Result<Estimate> {
        let elapsed = if self.started {
            input.elapsed.as_secs_f64()
        } else {
            0.0
        };
        self.started = true;
        self.since_load = if input.loaded == Some(false) && elapsed <= MAX_GAP {
            self.since_load.map(|s| s + elapsed)
        } else {
            Some(0.0)
        };
        let mut values = Vec::with_capacity(self.calibration.terms.len());
        for term in &self.calibration.terms {
            let sensor = term.sensor;
            let reason = match input.snapshot.get(term.sensor) {
                Some(Ok(reading)) => {
                    values.push(f64::from(reading.millidegrees) / 1000.0);
                    continue;
                }
                Some(Err(e)) => format!("no usable reading: {e}"),
                None => "not read".into(),
            };
            self.reset();
            return Err(Error::invalid(sensor.name(), reason));
        }
        if elapsed > MAX_GAP {
            self.reset();
        }
        let filtered = match self.filtered.take() {
            Some(mut filtered) => {
                for ((f, v), term) in filtered
                    .iter_mut()
                    .zip(&values)
                    .zip(&self.calibration.terms)
                {
                    *f += gain(elapsed, term.time_constant) * (v - *f);
                }
                filtered
            }
            None => values,
        };
        let weighted: f64 = filtered
            .iter()
            .zip(&self.calibration.terms)
            .map(|(f, term)| f * term.weight)
            .sum();
        self.filtered = Some(filtered);
        let raw = weighted - self.calibration.offset;
        let room = match (self.room, self.calibration.smoothing > 0.0) {
            (Some(previous), true) => {
                previous + gain(elapsed, self.calibration.smoothing) * (raw - previous)
            }
            _ => raw,
        };
        if !ROOM_RANGE.contains(&room) {
            self.reset();
            return Err(Error::invalid(
                "room temperature",
                format!(
                    "{room:.1} \u{b0}C is outside {} to {} \u{b0}C",
                    ROOM_RANGE.start(),
                    ROOM_RANGE.end()
                ),
            ));
        }
        self.room = Some(room);
        let state = if input.uptime.as_secs_f64() < self.calibration.warm_up {
            State::WarmingUp
        } else if input.loaded.is_none() {
            State::LoadUnknown
        } else if input.loaded == Some(true)
            || self
                .since_load
                .is_some_and(|s| s < self.calibration.load_settle)
        {
            State::LoadSettling
        } else {
            State::Settled
        };
        Ok(Estimate {
            weighted,
            room,
            state,
            calibrated: self.calibration.calibrated,
        })
    }
}
