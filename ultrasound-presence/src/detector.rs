use crate::{
    Fault,
    config::{Config, Rate},
    demod::{BASEBAND_HZ, Demodulator},
    fft::{Complex, Fft, POINTS},
    window::kaiser,
};
use std::time::Duration;

const HOP: usize = POINTS / 4;
const WINDOW_BETA: f64 = 8.5;
const DOPPLER: std::ops::RangeInclusive<usize> = 5..=137;
const GUARD: std::ops::RangeInclusive<usize> = 171..=300;
const SETTLE_HOPS: u32 = 12;
const LEARN_HOPS: u32 = 36;
const LEARN_LIMIT: Duration = Duration::from_secs(60);
const BLIND_LIMIT: Duration = Duration::from_secs(5);
const RECENT: u32 = 8;
const TRIGGER_VOTES: u32 = 6;
const SUSTAIN_VOTES: u32 = 2;
const ON: f32 = 6.31;
const OFF: f32 = 2.51;
const LOWEST_FLOOR: f32 = 3.2e-9;
const LOWEST_CARRIER: f32 = 1.0e-10;
const CARRIER_OVER_GUARD: f32 = 1_000.0;
const NO_CARRIER_OVER_GUARD: f32 = 0.1;
const SYMMETRY_LIMIT: f32 = 0.7;
const FLOOR_DOWN: f32 = 0.043;
const FLOOR_UP: f32 = 0.0043;
const FLOOR_CREEP: f32 = 1.000_98;
const CLIPPED: f32 = 0.999;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    Learning,
    NoEcho,
    Masked,
    Clear,
    Occupied,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    pub carrier: f32,
    pub score: f32,
    pub symmetry: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct Bands {
    carrier: f32,
    doppler: f32,
    guard: f32,
    symmetry: f32,
    echo: bool,
    absent: bool,
}

impl Bands {
    fn lowest(&self) -> f32 {
        self.guard.max(self.carrier * LOWEST_FLOOR)
    }
}

#[derive(Clone, Debug)]
pub struct Detector<const C: usize> {
    demodulator: Demodulator<C>,
    fft: Fft,
    window: [f32; POINTS],
    gain: f32,
    power: f32,
    baseband: [[Complex; POINTS]; C],
    at: usize,
    fresh: usize,
    work: [Complex; POINTS],
    floor: [f32; C],
    average: [f32; C],
    levels: [Levels; C],
    hops: u32,
    learned: u32,
    tried: u32,
    learn_limit: u32,
    missing: u32,
    blind: u32,
    blind_limit: u32,
    trigger: u32,
    sustain: u32,
    clipped: u32,
    reading: Reading,
    since_motion: u32,
    since_clear: u32,
    hold: u32,
    cooldown: u32,
    last: [f32; C],
    same: u32,
    frozen: u32,
}

impl<const C: usize> Detector<C> {
    pub fn new(config: &Config) -> Self {
        let window: [f32; POINTS] =
            std::array::from_fn(|index| kaiser(index, POINTS, WINDOW_BETA) as f32);
        Self {
            demodulator: Demodulator::new(config),
            fft: Fft::new(),
            gain: window.iter().sum(),
            power: window.iter().map(|w| w * w).sum::<f32>() * POINTS as f32,
            window,
            baseband: [[[0.0; 2]; POINTS]; C],
            at: 0,
            fresh: 0,
            work: [[0.0; 2]; POINTS],
            floor: [0.0; C],
            average: [0.0; C],
            levels: [Levels::default(); C],
            hops: 0,
            learned: 0,
            tried: 0,
            learn_limit: hops(LEARN_LIMIT),
            missing: 0,
            blind: 0,
            blind_limit: hops(BLIND_LIMIT),
            trigger: 0,
            sustain: 0,
            clipped: 0,
            reading: Reading::Learning,
            since_motion: 0,
            since_clear: 0,
            hold: hops(config.timing().hold),
            cooldown: hops(config.timing().cooldown),
            last: [0.0; C],
            same: 0,
            frozen: frozen_limit(config.rate()),
        }
    }

    pub fn reset(&mut self) {
        self.demodulator.reset();
        self.baseband = [[[0.0; 2]; POINTS]; C];
        self.at = 0;
        self.fresh = 0;
        self.levels = [Levels::default(); C];
        self.hops = 0;
        self.missing = 0;
        self.clipped = 0;
        self.relearn();
        self.since_motion = 0;
        self.since_clear = 0;
    }

    pub fn reading(&self) -> Reading {
        self.reading
    }

    pub fn levels(&self) -> &[Levels; C] {
        &self.levels
    }

    pub fn inspect(&mut self, frame: &[f32; C]) -> Result<(), Fault> {
        if !frame.iter().all(|sample| sample.is_finite()) {
            self.same = 0;
            return Err(Fault::Sample);
        }
        if *frame == self.last {
            self.same = self.same.saturating_add(1);
        } else {
            self.same = 0;
            self.last = *frame;
        }
        if self.same >= self.frozen {
            return Err(Fault::Frozen);
        }
        Ok(())
    }

    pub fn push(&mut self, frame: &[f32; C]) -> Result<Reading, Fault> {
        self.inspect(frame)?;
        if frame.iter().any(|sample| sample.abs() >= CLIPPED) {
            self.clipped = (POINTS / HOP) as u32 + 1;
        }
        let tidy = frame.map(|sample| if sample.is_normal() { sample } else { 0.0 });
        let tidy = tidy.map(|sample| sample.clamp(-1.0, 1.0));
        let Some(values) = self.demodulator.push(&tidy) else {
            return Ok(self.reading);
        };
        for (line, value) in self.baseband.iter_mut().zip(values) {
            line[self.at] = value;
        }
        self.at = (self.at + 1) % POINTS;
        self.fresh += 1;
        if self.fresh == HOP {
            self.fresh = 0;
            self.hop();
        }
        Ok(self.reading)
    }

    fn hop(&mut self) {
        self.hops = self.hops.saturating_add(1);
        if self.hops <= SETTLE_HOPS {
            return;
        }
        let mut bands = [Bands::default(); C];
        for (channel, band) in bands.iter_mut().enumerate() {
            *band = self.analyse(channel);
        }
        let needed = votes_needed(C);
        let clipped = self.clipped > 0;
        self.clipped = self.clipped.saturating_sub(1);
        if bands.iter().filter(|band| !band.absent).count() < needed {
            self.missing = (self.missing + 1).min(SETTLE_HOPS);
        } else {
            self.missing = 0;
        }
        if clipped || bands.iter().filter(|band| band.echo).count() < needed {
            self.unheard(&bands);
            return;
        }
        self.blind = self.blind.saturating_sub(1);
        match self.reading {
            Reading::NoEcho => self.relearn(),
            Reading::Masked if self.blind > 0 => return,
            Reading::Masked => self.relearn(),
            Reading::Learning | Reading::Clear | Reading::Occupied => {}
        }
        if self.reading == Reading::Learning {
            self.learn(&bands, needed);
            return;
        }
        let (mut on, mut off) = (0, 0);
        for (channel, band) in bands.iter().enumerate() {
            let floor = self.floor[channel].max(band.lowest());
            let score = if floor > 0.0 {
                band.doppler / floor
            } else {
                0.0
            };
            self.levels[channel] = Levels {
                carrier: band.carrier,
                score,
                symmetry: band.symmetry,
            };
            let moving = band.echo && band.symmetry < SYMMETRY_LIMIT;
            on += usize::from(moving && score >= ON);
            off += usize::from(moving && score >= OFF);
        }
        for ((floor, band), level) in self.floor.iter_mut().zip(&bands).zip(&self.levels) {
            *floor = if band.doppler < *floor {
                *floor + (band.doppler - *floor) * FLOOR_DOWN
            } else if level.score >= OFF {
                (*floor * FLOOR_CREEP).min(band.doppler)
            } else {
                *floor + (band.doppler - *floor) * FLOOR_UP
            };
            *floor = floor.max(band.carrier * LOWEST_FLOOR);
        }
        self.advance(on >= needed, off >= needed);
    }

    fn relearn(&mut self) {
        self.reading = Reading::Learning;
        self.floor = [0.0; C];
        self.average = [0.0; C];
        self.learned = 0;
        self.tried = 0;
        self.blind = 0;
        self.trigger = 0;
        self.sustain = 0;
    }

    fn unheard(&mut self, bands: &[Bands; C]) {
        for (level, band) in self.levels.iter_mut().zip(bands) {
            *level = Levels {
                carrier: band.carrier,
                ..Levels::default()
            };
        }
        self.blind = (self.blind + 1).min(self.blind_limit);
        let reading = if self.missing >= SETTLE_HOPS {
            Reading::NoEcho
        } else if self.blind >= self.blind_limit && self.reading != Reading::NoEcho {
            Reading::Masked
        } else {
            return;
        };
        self.reading = reading;
        self.trigger = 0;
        self.sustain = 0;
    }

    fn learn(&mut self, bands: &[Bands; C], needed: usize) {
        let moving = bands
            .iter()
            .filter(|band| band.symmetry < SYMMETRY_LIMIT && band.doppler >= band.lowest() * ON)
            .count();
        self.tried += 1;
        mean(&mut self.average, bands, self.tried);
        if moving >= needed {
            self.learned = 0;
        } else {
            self.learned += 1;
            mean(&mut self.floor, bands, self.learned);
        }
        if self.learned < LEARN_HOPS {
            if self.tried < self.learn_limit {
                return;
            }
            self.floor = self.average;
        }
        self.reading = Reading::Clear;
        self.since_clear = self.cooldown;
    }

    fn advance(&mut self, on: bool, off: bool) {
        let recent = |bits: u32, new: bool| ((bits << 1) | u32::from(new)) & ((1 << RECENT) - 1);
        self.trigger = recent(self.trigger, on);
        self.sustain = recent(self.sustain, off);
        match self.reading {
            Reading::Clear => {
                self.since_clear = self.since_clear.saturating_add(1);
                if self.trigger.count_ones() >= TRIGGER_VOTES && self.since_clear > self.cooldown {
                    self.reading = Reading::Occupied;
                    self.since_motion = 0;
                }
            }
            Reading::Occupied => {
                if self.sustain.count_ones() >= SUSTAIN_VOTES {
                    self.since_motion = 0;
                } else {
                    self.since_motion = self.since_motion.saturating_add(1);
                }
                if self.since_motion >= self.hold {
                    self.reading = Reading::Clear;
                    self.since_clear = 0;
                    self.trigger = 0;
                }
            }
            Reading::Learning | Reading::NoEcho | Reading::Masked => {}
        }
    }

    fn analyse(&mut self, channel: usize) -> Bands {
        let line = &self.baseband[channel];
        let mut mean = [0.0f32; 2];
        let ordered = || line[self.at..].iter().chain(&line[..self.at]);
        for (value, weight) in ordered().zip(&self.window) {
            mean[0] += value[0] * weight;
            mean[1] += value[1] * weight;
        }
        mean = mean.map(|part| part / self.gain);
        for ((slot, value), weight) in self.work.iter_mut().zip(ordered()).zip(&self.window) {
            *slot = [(value[0] - mean[0]) * weight, (value[1] - mean[1]) * weight];
        }
        self.fft.run(&mut self.work);
        let energy = |[re, im]: Complex| re * re + im * im;
        let mut doppler = 0.0;
        let mut pair = [0.0f32; 2];
        for bin in DOPPLER {
            let (up, down) = (self.work[bin], self.work[POINTS - bin]);
            doppler += energy(up) + energy(down);
            pair[0] += up[0] * down[0] - up[1] * down[1];
            pair[1] += up[0] * down[1] + up[1] * down[0];
        }
        let mut guard = 0.0;
        for bin in GUARD {
            guard += energy(self.work[bin]) + energy(self.work[POINTS - bin]);
        }
        let share = DOPPLER.count() as f32 / GUARD.count() as f32;
        let carrier = energy(mean);
        let doppler = doppler / self.power;
        let guard = guard * share / self.power;
        Bands {
            carrier,
            doppler,
            guard,
            symmetry: if doppler > 0.0 {
                2.0 * energy(pair).sqrt() / (doppler * self.power)
            } else {
                0.0
            },
            echo: carrier > LOWEST_CARRIER && carrier > guard * CARRIER_OVER_GUARD,
            absent: carrier <= LOWEST_CARRIER || carrier <= guard * NO_CARRIER_OVER_GUARD,
        }
    }
}

fn mean<const C: usize>(average: &mut [f32; C], bands: &[Bands; C], count: u32) {
    for (average, band) in average.iter_mut().zip(bands) {
        *average += (band.doppler - *average) / count as f32;
    }
}

fn votes_needed(channels: usize) -> usize {
    channels.clamp(1, 2)
}

fn hops(time: Duration) -> u32 {
    (time.as_secs_f64() * f64::from(BASEBAND_HZ) / HOP as f64).ceil() as u32
}

fn frozen_limit(rate: Rate) -> u32 {
    rate.hz() / 10
}
