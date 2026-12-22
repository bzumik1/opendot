use crate::seal;
use opendot_speaker_dsp::{
    Coefficients, Filter, Limits, Profile, Rate, Shape, Source, Step, Tuning, decibels,
};
use std::fmt::Write;

pub const MAX_INPUT: usize = 4 * 1024 * 1024;
const MIN_POINTS: usize = 16;
const LOUDEST: f64 = 300.0;
const RATE: f64 = 96_000.0;
const STEPS_PER_OCTAVE: f64 = 24.0;
const SMOOTH_STEPS: usize = 2;
const MIN_GRID: usize = 25;
const PEAK_Q: [f64; 8] = [0.5, 0.7, 1.0, 1.4, 2.0, 3.0, 4.5, 6.0];
const SHELF_Q: [f64; 2] = [0.5, 0.7];
const GAINS: [f64; 8] = [-12.0, -9.0, -6.0, -4.0, -3.0, -2.0, -1.0, -0.5];
const WORST: f64 = -12.0;
const BEST: f64 = -0.5;
const PEAK_Q_RANGE: (f64, f64) = (0.5, 6.0);
const SHELF_Q_RANGE: (f64, f64) = (0.3, 0.7);
const MIN_SHARE: f64 = 0.01;
const BELOW_WEIGHT: f64 = 2.0;
const RETRIES: usize = 64;
const PERCENTILE: f64 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub filters: usize,
    pub from: f64,
    pub to: f64,
    pub tilt: f64,
    pub device_local: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            filters: 8,
            from: 150.0,
            to: 16_000.0,
            tilt: 0.0,
            device_local: false,
        }
    }
}

impl Options {
    pub fn check(&self) -> Result<(), String> {
        if !(1..=32).contains(&self.filters) {
            return Err("--filters must be from 1 to 32".into());
        }
        if !(self.from.is_finite() && self.from >= 100.0) {
            return Err("--from must be at least 100 Hz".into());
        }
        if !(self.to.is_finite() && self.to <= 20_000.0) {
            return Err("--to must be at most 20000 Hz".into());
        }
        if self.to < self.from * 2.0 {
            return Err("--to must be at least one octave above --from".into());
        }
        if !(-3.0..=0.0).contains(&self.tilt) {
            return Err("--tilt must be from -3 to 0 dB per octave".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fitted {
    pub filters: Vec<Filter>,
    pub before: f64,
    pub after: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub draft: String,
    pub fitted: Fitted,
}

fn value(field: Option<&str>, at: usize) -> Result<f64, String> {
    let field = field.ok_or_else(|| format!("line {at}: a row needs a frequency and a level"))?;
    let number: f64 = field
        .parse()
        .map_err(|_| format!("line {at}: {field:?} is not a number"))?;
    if number.is_finite() {
        Ok(number)
    } else {
        Err(format!("line {at}: {field:?} is not a finite number"))
    }
}

pub fn parse(bytes: &[u8]) -> Result<Vec<(f64, f64)>, String> {
    if bytes.len() > MAX_INPUT {
        return Err("the measurement is larger than 4 MiB".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "the measurement is not UTF-8 text")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut points: Vec<(f64, f64)> = Vec::new();
    let mut header = false;
    for (n, line) in text.lines().enumerate() {
        let at = n + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with(['*', '#']) {
            continue;
        }
        let mut fields = line
            .split(|c: char| matches!(c, ',' | ';') || c.is_whitespace())
            .filter(|field| !field.is_empty());
        let first = fields.next();
        let numeric = first.is_some_and(|field| field.parse::<f64>().is_ok());
        if points.is_empty() && !header && !numeric {
            header = true;
            continue;
        }
        let hz = value(first, at)?;
        let db = value(fields.next(), at)?;
        if hz <= 0.0 || points.last().is_some_and(|last| hz <= last.0) {
            return Err(format!("line {at}: the frequency does not rise"));
        }
        if db.abs() > LOUDEST {
            return Err(format!(
                "line {at}: the level is not within {LOUDEST} dB of zero"
            ));
        }
        points.push((hz, db));
    }
    if points.len() < MIN_POINTS {
        return Err(format!(
            "the measurement has {} points, at least {MIN_POINTS} are needed",
            points.len()
        ));
    }
    Ok(points)
}

fn interpolate(points: &[(f64, f64)], hz: f64) -> f64 {
    let at = points.partition_point(|point| point.0 < hz);
    match (
        at.checked_sub(1).and_then(|before| points.get(before)),
        points.get(at),
    ) {
        (Some(&(h0, d0)), Some(&(h1, d1))) => d0 + (d1 - d0) * (hz / h0).ln() / (h1 / h0).ln(),
        (Some(&(_, db)), None) | (None, Some(&(_, db))) => db,
        (None, None) => 0.0,
    }
}

fn smooth(raw: &[f64]) -> Vec<f64> {
    (0..raw.len())
        .map(|n| {
            let low = n.saturating_sub(SMOOTH_STEPS);
            let high = (n + SMOOTH_STEPS).min(raw.len().saturating_sub(1));
            raw.get(low..=high).map_or(0.0, |window| {
                window.iter().sum::<f64>() / window.len() as f64
            })
        })
        .collect()
}

struct Problem {
    hz: Vec<f64>,
    miss: Vec<f64>,
    low: f64,
    high: f64,
}

fn problem(points: &[(f64, f64)], options: &Options) -> Result<Problem, String> {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return Err("the measurement is empty".into());
    };
    let low = options.from.max(first.0);
    let high = options.to.min(last.0);
    let hz: Vec<f64> = (0..)
        .map(|k| low * 2f64.powf(f64::from(k) / STEPS_PER_OCTAVE))
        .take_while(|hz| *hz <= high)
        .collect();
    if hz.len() < MIN_GRID {
        return Err("the measurement covers less than one octave of the range".into());
    }
    let raw: Vec<f64> = hz.iter().map(|hz| interpolate(points, *hz)).collect();
    let smooth = smooth(&raw);
    let slope: Vec<f64> = hz
        .iter()
        .map(|hz| options.tilt * (hz / low).log2())
        .collect();
    let mut flat: Vec<f64> = smooth.iter().zip(&slope).map(|(m, s)| m - s).collect();
    flat.sort_by(f64::total_cmp);
    let level = flat
        .get(((flat.len().saturating_sub(1)) as f64 * PERCENTILE) as usize)
        .copied()
        .unwrap_or(0.0);
    let miss: Vec<f64> = smooth
        .iter()
        .zip(&slope)
        .map(|(m, s)| m - s - level)
        .collect();
    Ok(Problem {
        hz,
        miss,
        low,
        high,
    })
}

fn design(filter: &Filter) -> Coefficients {
    let make = match filter.shape {
        Shape::Peak => Coefficients::peak,
        Shape::LowShelf => Coefficients::low_shelf,
        Shape::HighShelf => Coefficients::high_shelf,
    };
    make(RATE, filter.hz, filter.db, filter.q)
}

fn gains<'a>(filter: &Filter, hz: &'a [f64]) -> impl Iterator<Item = f64> + 'a {
    let section = design(filter);
    hz.iter()
        .map(move |hz| decibels(section.response(RATE, *hz)))
}

fn weighted(error: f64) -> f64 {
    if error < 0.0 {
        BELOW_WEIGHT * error * error
    } else {
        error * error
    }
}

fn total(errors: &[f64]) -> f64 {
    errors.iter().map(|error| weighted(*error)).sum()
}

fn cost_with(errors: &[f64], hz: &[f64], filter: &Filter) -> f64 {
    errors
        .iter()
        .zip(gains(filter, hz))
        .map(|(error, gain)| weighted(error + gain))
        .sum()
}

fn rms(errors: &[f64]) -> f64 {
    if errors.is_empty() {
        return 0.0;
    }
    (errors.iter().map(|error| error * error).sum::<f64>() / errors.len() as f64).sqrt()
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

pub fn accepts(filters: &[Filter]) -> bool {
    let profile = Profile {
        source: Source::Measured,
        limits: Limits::default(),
        steps: vec![Step {
            up_to: 100,
            filters: filters.to_vec(),
        }],
    };
    Rate::ALL
        .into_iter()
        .all(|rate| Tuning::compile(&profile, rate).is_ok())
}

fn candidates(problem: &Problem) -> Vec<Filter> {
    let mut found = Vec::new();
    let centres = (0..)
        .map(|k| problem.low * 2f64.powf(f64::from(k) / 12.0))
        .take_while(|hz| *hz <= problem.high);
    for centre in centres {
        let hz = round1(centre);
        for db in GAINS {
            for q in PEAK_Q {
                found.push(Filter {
                    shape: Shape::Peak,
                    hz,
                    db,
                    q,
                });
            }
            for q in SHELF_Q {
                for shape in [Shape::LowShelf, Shape::HighShelf] {
                    found.push(Filter { shape, hz, db, q });
                }
            }
        }
    }
    found
}

fn current(problem: &Problem, filters: &[Filter]) -> Vec<f64> {
    let mut errors = problem.miss.clone();
    for filter in filters {
        for (error, gain) in errors.iter_mut().zip(gains(filter, &problem.hz)) {
            *error += gain;
        }
    }
    errors
}

fn greedy(problem: &Problem, count: usize) -> Vec<Filter> {
    let found = candidates(problem);
    let mut chosen: Vec<Filter> = Vec::new();
    let mut errors = problem.miss.clone();
    for _ in 0..count {
        let base = total(&errors);
        let mut ranked: Vec<(f64, &Filter)> = found
            .iter()
            .map(|filter| (cost_with(&errors, &problem.hz, filter), filter))
            .filter(|(cost, _)| base - cost > MIN_SHARE * base && base - cost > 1e-9)
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut next = None;
        for (_, filter) in ranked.into_iter().take(RETRIES) {
            let mut trial = chosen.clone();
            trial.push(*filter);
            if accepts(&trial) {
                next = Some(*filter);
                break;
            }
        }
        let Some(filter) = next else {
            break;
        };
        for (error, gain) in errors.iter_mut().zip(gains(&filter, &problem.hz)) {
            *error += gain;
        }
        chosen.push(filter);
    }
    chosen
}

fn variants(old: &Filter, octave: f64, db: f64, ratio: f64, problem: &Problem) -> Vec<Filter> {
    let (low_q, high_q) = match old.shape {
        Shape::Peak => PEAK_Q_RANGE,
        Shape::LowShelf | Shape::HighShelf => SHELF_Q_RANGE,
    };
    let make = |hz: f64, gain: f64, q: f64| Filter {
        shape: old.shape,
        hz: round1(hz.clamp(problem.low, problem.high)),
        db: round1(gain.clamp(WORST, BEST)),
        q: round2(q.clamp(low_q, high_q)),
    };
    let shift = 2f64.powf(octave);
    vec![
        make(old.hz * shift, old.db, old.q),
        make(old.hz / shift, old.db, old.q),
        make(old.hz, old.db + db, old.q),
        make(old.hz, old.db - db, old.q),
        make(old.hz, old.db, old.q * (1.0 + ratio)),
        make(old.hz, old.db, old.q / (1.0 + ratio)),
    ]
}

fn refine(problem: &Problem, chosen: &mut Vec<Filter>) {
    let passes = [
        (1.0 / 12.0, 1.0, 0.25),
        (1.0 / 24.0, 0.5, 0.12),
        (1.0 / 48.0, 0.2, 0.06),
    ];
    let mut errors = current(problem, chosen);
    for (octave, db, ratio) in passes {
        for at in 0..chosen.len() {
            let Some(old) = chosen.get(at).copied() else {
                continue;
            };
            let rest: Vec<f64> = errors
                .iter()
                .zip(gains(&old, &problem.hz))
                .map(|(error, gain)| error - gain)
                .collect();
            let mut best = (total(&errors), None);
            for next in variants(&old, octave, db, ratio, problem) {
                let cost = cost_with(&rest, &problem.hz, &next);
                if cost < best.0 - 1e-12 {
                    best = (cost, Some(next));
                }
            }
            let Some(next) = best.1 else {
                continue;
            };
            let mut trial = chosen.clone();
            if let Some(slot) = trial.get_mut(at) {
                *slot = next;
            }
            if accepts(&trial) {
                *chosen = trial;
                errors = rest
                    .iter()
                    .zip(gains(&next, &problem.hz))
                    .map(|(error, gain)| error + gain)
                    .collect();
            }
        }
    }
}

pub fn fit(points: &[(f64, f64)], options: &Options) -> Result<Fitted, String> {
    options.check()?;
    let problem = problem(points, options)?;
    let mut filters = greedy(&problem, options.filters);
    refine(&problem, &mut filters);
    filters.sort_by(|a, b| a.hz.total_cmp(&b.hz));
    let after = rms(&current(&problem, &filters));
    Ok(Fitted {
        before: rms(&problem.miss),
        after,
        filters,
    })
}

pub fn draft(filters: &[Filter], device_local: bool) -> String {
    let source = if device_local {
        "device-local"
    } else {
        "measured"
    };
    let mut text =
        format!("opendot-speaker-profile 1\namplifier max98396\nsource {source}\nstep 100\n");
    for filter in filters {
        let name = match filter.shape {
            Shape::Peak => "peak",
            Shape::LowShelf => "low-shelf",
            Shape::HighShelf => "high-shelf",
        };
        let _ = writeln!(
            text,
            "{name} {:.1} {:.1} {:.2}",
            filter.hz, filter.db, filter.q
        );
    }
    text
}

pub fn make(bytes: &[u8], options: &Options) -> Result<Made, String> {
    let points = parse(bytes)?;
    let fitted = fit(&points, options)?;
    let text = draft(&fitted.filters, options.device_local);
    seal::seal_text(&text).map_err(|reason| format!("the draft was refused: {reason}"))?;
    Ok(Made {
        draft: text,
        fitted,
    })
}
