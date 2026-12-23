use crate::{Error, Result, sensors::Sensor};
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
            terms: vec![Term {
                sensor: Sensor::Ntc0,
                weight: 1.0,
                time_constant: 0.0,
            }],
            warm_up: 6000.0,
            load_settle: 6000.0,
            smoothing: 0.0,
        }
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
        let mut weights: [Option<(f64, usize)>; 5] = [None; 5];
        let mut constants: [Option<(f64, usize)>; 5] = [None; 5];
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
            match key {
                "offset" | "warm_up" | "load_settle" | "smoothing" => {}
                _ => {
                    let (name, field) = key
                        .split_once('.')
                        .ok_or_else(|| fail(line, format!("unknown key {key:?}")))?;
                    if name == "ntc2" {
                        return Err(fail(line, "ntc2 is not a temperature and takes no terms"));
                    }
                    if !["ntc0", "ntc1", "ntc3", "ntc4"].contains(&name)
                        || !["weight", "time_constant"].contains(&field)
                    {
                        return Err(fail(line, format!("unknown key {key:?}")));
                    }
                }
            }
            if seen.contains(&key) {
                return Err(fail(line, format!("duplicate key {key:?}")));
            }
            seen.push(key);
            match key {
                "offset" => {
                    calibration.offset = value(line, text, -10.0..=30.0)?;
                    calibration.calibrated = true;
                }
                "warm_up" => calibration.warm_up = value(line, text, SECONDS)?,
                "load_settle" => calibration.load_settle = value(line, text, SECONDS)?,
                "smoothing" => calibration.smoothing = value(line, text, SECONDS)?,
                _ => {
                    let (name, field) = key.split_once('.').unwrap_or_default();
                    let sensor = Sensor::ALL
                        .iter()
                        .position(|s| s.name() == name)
                        .unwrap_or_default();
                    if field == "weight" {
                        let weight = value(line, text, -2.0..=2.0)?;
                        if weight == 0.0 {
                            return Err(fail(line, "a weight of zero is not a term"));
                        }
                        weights[sensor] = Some((weight, line));
                    } else {
                        constants[sensor] = Some((value(line, text, SECONDS)?, line));
                    }
                }
            }
        }
        if weights.iter().any(Option::is_some) {
            calibration.terms.clear();
            for (sensor, given) in Sensor::ALL.into_iter().zip(weights) {
                if let Some((weight, _)) = given {
                    calibration.terms.push(Term {
                        sensor,
                        weight,
                        time_constant: constants[sensor.index()].map_or(0.0, |c| c.0),
                    });
                }
            }
            for (sensor, given) in Sensor::ALL.into_iter().zip(constants) {
                if let Some((_, line)) = given
                    && weights[sensor.index()].is_none()
                {
                    return Err(fail(
                        line,
                        format!(
                            "{}.time_constant without {}.weight",
                            sensor.name(),
                            sensor.name()
                        ),
                    ));
                }
            }
            let sum: f64 = calibration.terms.iter().map(|t| t.weight).sum();
            if (sum - 1.0).abs() > 0.001 {
                let line = weights.iter().flatten().map(|w| w.1).max().unwrap_or(0);
                return Err(fail(
                    line,
                    format!("the weights sum to {sum}, they must sum to 1 within 0.001"),
                ));
            }
        } else {
            for (sensor, given) in Sensor::ALL.into_iter().zip(constants) {
                if let Some((time_constant, line)) = given {
                    if sensor != Sensor::Ntc0 {
                        return Err(fail(
                            line,
                            format!(
                                "{}.time_constant without {}.weight",
                                sensor.name(),
                                sensor.name()
                            ),
                        ));
                    }
                    calibration.terms[0].time_constant = time_constant;
                }
            }
        }
        Ok(calibration)
    }
}
