use super::sensors::Sensor;
use crate::{Error, Result};
use std::ops::RangeInclusive;

const SECONDS: RangeInclusive<f64> = 0.0..=86_400.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Term {
    pub sensor: Sensor,
    pub weight: f64,
    pub time_constant: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Calibration {
    pub calibrated: bool,
    pub offset: f64,
    pub terms: Vec<Term>,
    pub warm_up: f64,
    pub load_settle: f64,
    pub smoothing: f64,
}

impl Default for Calibration {
    fn default() -> Self {
        Calibration {
            calibrated: false,
            offset: 5.5,
            terms: vec![ntc0(0.0)],
            warm_up: 6000.0,
            load_settle: 6000.0,
            smoothing: 0.0,
        }
    }
}

fn ntc0(time_constant: f64) -> Term {
    Term {
        sensor: Sensor::Ntc0,
        weight: 1.0,
        time_constant,
    }
}

struct Given {
    sensor: Sensor,
    weight: Option<(f64, usize)>,
    time_constant: Option<(f64, usize)>,
}

impl Given {
    fn orphan(&self) -> Option<Error> {
        let (_, line) = self.time_constant?;
        let name = self.sensor.name();
        Some(fail(
            line,
            format!("{name}.time_constant without {name}.weight"),
        ))
    }
}

fn fail(line: usize, reason: impl Into<String>) -> Error {
    Error::invalid(format!("line {line}"), reason)
}

fn value(line: usize, text: &str, range: RangeInclusive<f64>) -> Result<f64> {
    let number: f64 = text
        .parse()
        .map_err(|_| fail(line, format!("{text:?} is not a number")))?;
    if !number.is_finite() || !range.contains(&number) {
        return Err(fail(
            line,
            format!("{text} is outside {} to {}", range.start(), range.end()),
        ));
    }
    Ok(number)
}

impl Calibration {
    pub fn parse(text: &str) -> Result<Calibration> {
        let mut calibration = Calibration::default();
        let mut seen: Vec<&str> = Vec::new();
        let mut given: Vec<Given> = Sensor::ALL
            .into_iter()
            .map(|sensor| Given {
                sensor,
                weight: None,
                time_constant: None,
            })
            .collect();
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let (key, text) = raw
                .split_once('=')
                .ok_or_else(|| fail(line, "expected key = value"))?;
            let (key, text) = (key.trim(), text.trim());
            if seen.contains(&key) {
                return Err(fail(line, format!("duplicate key {key:?}")));
            }
            seen.push(key);
            match key {
                "offset" => {
                    calibration.offset = value(line, text, -10.0..=30.0)?;
                    calibration.calibrated = true;
                    continue;
                }
                "warm_up" => {
                    calibration.warm_up = value(line, text, SECONDS)?;
                    continue;
                }
                "load_settle" => {
                    calibration.load_settle = value(line, text, SECONDS)?;
                    continue;
                }
                "smoothing" => {
                    calibration.smoothing = value(line, text, SECONDS)?;
                    continue;
                }
                _ => {}
            }
            let unknown = || fail(line, format!("unknown key {key:?}"));
            let (name, field) = key.split_once('.').ok_or_else(unknown)?;
            let entry = given
                .iter_mut()
                .find(|g| g.sensor.name() == name)
                .ok_or_else(unknown)?;
            if entry.sensor == Sensor::Ntc2 {
                return Err(fail(line, "ntc2 is not a temperature and takes no terms"));
            }
            match field {
                "weight" => {
                    let weight = value(line, text, -2.0..=2.0)?;
                    if weight == 0.0 {
                        return Err(fail(line, "a weight of zero is not a term"));
                    }
                    entry.weight = Some((weight, line));
                }
                "time_constant" => {
                    entry.time_constant = Some((value(line, text, SECONDS)?, line));
                }
                _ => return Err(unknown()),
            }
        }
        let last = given.iter().filter_map(|g| g.weight).map(|w| w.1).max();
        if let Some(last) = last {
            calibration.terms.clear();
            for entry in &given {
                if let Some((weight, _)) = entry.weight {
                    calibration.terms.push(Term {
                        sensor: entry.sensor,
                        weight,
                        time_constant: entry.time_constant.map_or(0.0, |c| c.0),
                    });
                } else if let Some(error) = entry.orphan() {
                    return Err(error);
                }
            }
            let sum: f64 = calibration.terms.iter().map(|t| t.weight).sum();
            if (sum - 1.0).abs() > 0.001 {
                return Err(fail(
                    last,
                    format!("the weights sum to {sum}, they must sum to 1 within 0.001"),
                ));
            }
        } else {
            for entry in &given {
                match (entry.sensor, entry.time_constant) {
                    (Sensor::Ntc0, Some((time_constant, _))) => {
                        calibration.terms = vec![ntc0(time_constant)];
                    }
                    _ => {
                        if let Some(error) = entry.orphan() {
                            return Err(error);
                        }
                    }
                }
            }
        }
        Ok(calibration)
    }
}
