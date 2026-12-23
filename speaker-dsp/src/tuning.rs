use crate::{
    biquad::{Coefficients, Memory},
    level::{amplitude, decibels},
    profile::{Filter, Limits, Profile, Refusal, Shape, Source},
};

const LARGEST_POLE: f64 = 0.9999;
const LOWEST_HZ: f64 = 10.0;
const SPAN_HZ: (f64, f64) = (40.0, 16_000.0);
const SPAN_DB: f64 = 45.0;
const GRID: usize = 1_024;
const TRIAL_PART: usize = 4_096;
const TRIAL_REST: usize = 6 * TRIAL_PART;
const TRIAL_PEAK: f64 = 64.0;
const TRIAL_QUIET: f64 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    Hz48000,
    Hz96000,
}

impl Rate {
    pub const ALL: [Rate; 2] = [Rate::Hz48000, Rate::Hz96000];

    pub fn hz(self) -> f64 {
        match self {
            Rate::Hz48000 => 48_000.0,
            Rate::Hz96000 => 96_000.0,
        }
    }
}

fn design(filter: &Filter, rate: f64) -> Coefficients {
    let make = match filter.shape {
        Shape::Peak => Coefficients::peak,
        Shape::LowShelf => Coefficients::low_shelf,
        Shape::HighShelf => Coefficients::high_shelf,
    };
    make(rate, filter.hz, filter.db, filter.q)
}

fn grid(rate: f64, filters: &[Filter]) -> impl Iterator<Item = f64> {
    let top = rate / 2.0;
    (0..=GRID)
        .map(move |n| LOWEST_HZ * (top / LOWEST_HZ).powf(n as f64 / GRID as f64))
        .chain(filters.iter().map(|filter| filter.hz))
        .chain([SPAN_HZ.0, SPAN_HZ.1])
}

fn checked(filters: &[Filter], rate: f64) -> Result<(Vec<Coefficients>, f64), Refusal> {
    let sections: Vec<Coefficients> = filters.iter().map(|filter| design(filter, rate)).collect();
    if !sections
        .iter()
        .all(|section| section.finite() && section.pole_radius() <= LARGEST_POLE)
    {
        return Err(Refusal::Unstable);
    }
    let mut highest = f64::NEG_INFINITY;
    let (mut top, mut bottom) = (f64::NEG_INFINITY, f64::INFINITY);
    for hz in grid(rate, filters) {
        let db: f64 = sections
            .iter()
            .map(|section| decibels(section.response(rate, hz)))
            .sum();
        if !db.is_finite() {
            return Err(Refusal::Unstable);
        }
        highest = highest.max(db);
        if (SPAN_HZ.0..=SPAN_HZ.1).contains(&hz) {
            (top, bottom) = (top.max(db), bottom.min(db));
        }
    }
    if top - bottom > SPAN_DB {
        return Err(Refusal::Span);
    }
    Ok((sections, highest))
}

fn trial(sections: &[Coefficients]) -> Result<(), Refusal> {
    let mut memories = vec![Memory::default(); sections.len()];
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let (mut early, mut late): (f64, f64) = (0.0, 0.0);
    for n in 0..4 * TRIAL_PART + TRIAL_REST {
        let x = match n / TRIAL_PART {
            0 => 0.0,
            1 if n % TRIAL_PART == 0 => 1.0,
            2 if n / 240 % 2 == 0 => 1.0,
            2 => -1.0,
            3 => {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
            }
            _ => 0.0,
        };
        let y = sections
            .iter()
            .zip(&mut memories)
            .fold(x, |x, (section, memory)| memory.run(section, x));
        if !y.is_finite() || y.abs() > TRIAL_PEAK || (n < TRIAL_PART && y != 0.0) {
            return Err(Refusal::Trial);
        }
        if (4 * TRIAL_PART..5 * TRIAL_PART).contains(&n) {
            early = early.max(y.abs());
        } else if n >= 3 * TRIAL_PART + TRIAL_REST {
            late = late.max(y.abs());
        }
    }
    if late > TRIAL_QUIET && late > early / 2.0 {
        return Err(Refusal::Trial);
    }
    Ok(())
}

pub struct Tone {
    pub up_to: u8,
    pub sections: Vec<Coefficients>,
}

pub struct Tuning {
    pub(crate) rate: Rate,
    pub(crate) limits: Limits,
    pub(crate) tones: Vec<Tone>,
    pub(crate) trim: f64,
    outcome: Result<Source, Refusal>,
}

impl Tuning {
    pub fn flat(rate: Rate, reason: Refusal) -> Self {
        Self {
            rate,
            limits: Limits::default(),
            tones: Vec::new(),
            trim: 1.0,
            outcome: Err(reason),
        }
    }

    pub fn load(profile: Result<Vec<u8>, Refusal>, rate: Rate) -> Self {
        profile
            .and_then(|bytes| Profile::parse(&bytes))
            .and_then(|profile| Self::compile(&profile, rate))
            .unwrap_or_else(|reason| Self::flat(rate, reason))
    }

    pub fn compile(profile: &Profile, rate: Rate) -> Result<Self, Refusal> {
        profile.check()?;
        let mut tones = Vec::with_capacity(profile.steps.len());
        let mut highest = f64::NEG_INFINITY;
        for step in &profile.steps {
            for other in Rate::ALL {
                let (sections, peak) = checked(&step.filters, other.hz())?;
                if other == rate {
                    trial(&sections)?;
                    highest = highest.max(peak);
                    tones.push(Tone {
                        up_to: step.up_to,
                        sections,
                    });
                }
            }
        }
        Ok(Self {
            rate,
            limits: profile.limits,
            tones,
            trim: amplitude((-highest).min(0.0)),
            outcome: Ok(profile.source),
        })
    }

    pub fn outcome(&self) -> Result<Source, Refusal> {
        self.outcome
    }

    pub fn rate(&self) -> Rate {
        self.rate
    }

    pub fn decibels(&self, percent: u8, hz: f64) -> f64 {
        let sections = self.tone(percent).map_or(&[][..], |tone| &tone.sections);
        let rate = self.rate.hz();
        decibels(self.trim)
            + sections
                .iter()
                .map(|section| decibels(section.response(rate, hz)))
                .sum::<f64>()
    }

    pub(crate) fn position(&self, percent: u8) -> Option<usize> {
        self.tones.iter().position(|tone| percent <= tone.up_to)
    }

    fn tone(&self, percent: u8) -> Option<&Tone> {
        self.tones.get(self.position(percent)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_corner_of_the_filter_ranges_only_cuts() {
        for rate in Rate::ALL {
            for shape in [Shape::Peak, Shape::LowShelf, Shape::HighShelf] {
                let widths: &[f64] = match shape {
                    Shape::Peak => &[0.1, 0.5, 1.0, 10.0],
                    _ => &[0.1, 0.4, std::f64::consts::FRAC_1_SQRT_2],
                };
                for hz in [20.0, 63.0, 100.0, 1_000.0, 8_000.0, 20_000.0] {
                    for db in [-24.0, -12.0, -0.1, 0.0] {
                        for q in widths {
                            let filter = Filter {
                                shape,
                                hz,
                                db,
                                q: *q,
                            };
                            let section = design(&filter, rate.hz());
                            for hz in grid(rate.hz(), &[filter]) {
                                let gain = decibels(section.response(rate.hz(), hz));
                                assert!(gain <= 1e-6, "{filter:?} {hz} {gain}");
                                assert!(gain >= db - 1e-6, "{filter:?} {hz} {gain}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn overdamped_poles_are_measured_from_their_roots() {
        let filter = Filter {
            shape: Shape::Peak,
            hz: 20.0,
            db: -24.0,
            q: 0.1,
        };
        assert!(design(&filter, 96_000.0).pole_radius() > LARGEST_POLE);
        assert_eq!(checked(&[filter], 96_000.0).err(), Some(Refusal::Unstable));
    }

    #[test]
    fn trial_refuses_what_does_not_decay() {
        let ringing = Coefficients::high_pass(96_000.0, 20.0, 1e6);
        assert_eq!(trial(&[ringing]), Err(Refusal::Trial));
        let exploding = Coefficients::high_pass(96_000.0, 1_000.0, -1.0);
        assert_eq!(trial(&[exploding]), Err(Refusal::Trial));
        let broken = Coefficients::high_pass(96_000.0, 1_000.0, f64::NAN);
        assert_eq!(trial(&[broken]), Err(Refusal::Trial));
    }
}
