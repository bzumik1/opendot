#![allow(dead_code)]

use opendot_speaker_dsp::{
    Ceiling, Engine, Layout, Limit, Rate, Refusal, Start, Tuning, checksum_line,
};
use std::time::Instant;

pub const LOUD: Start = Start {
    percent: 100,
    muted: false,
    bypass: false,
};

pub struct Dice(pub u64);

impl Dice {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, end: usize) -> usize {
        (self.next() >> 16) as usize % end
    }

    pub fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn log_between(&mut self, low: f64, high: f64) -> f64 {
        self.between(low.ln(), high.ln()).exp()
    }
}

pub fn seal(lines: &str) -> Vec<u8> {
    let body = format!("opendot-speaker-profile 1\n{lines}");
    format!("{body}{}", checksum_line(&body)).into_bytes()
}

pub fn sealed(lines: &str) -> Vec<u8> {
    seal(&format!("amplifier max98396\nsource measured\n{lines}"))
}

pub fn random_filters(dice: &mut Dice, most: usize) -> String {
    let mut lines = String::new();
    for _ in 0..dice.below(most + 1) {
        let shape = ["peak", "low-shelf", "high-shelf"][dice.below(3)];
        let hz = dice.log_between(20.0, 20_000.0).clamp(20.0, 20_000.0);
        let db = dice.between(-24.0, 0.0);
        let q = match shape {
            "peak" => dice.log_between(0.1, 10.0).clamp(0.1, 10.0),
            _ => dice.log_between(0.1, 0.7).clamp(0.1, 0.7),
        };
        lines.push_str(&format!("{shape} {hz:.2} {db:.2} {q:.4}\n"));
    }
    lines
}

pub fn random_profile(dice: &mut Dice, most: usize) -> Vec<u8> {
    let mut lines = String::new();
    for limit in Limit::ALL {
        if dice.below(3) == 0 {
            let db = dice.between(-40.0, limit.highest());
            lines.push_str(&format!("limit {} {db:.2}\n", limit.name()));
        }
    }
    let mut up_to = 0;
    while up_to < 100 {
        up_to = (up_to + 12 + dice.below(60)).min(100);
        lines.push_str(&format!("step {up_to}\n"));
        lines.push_str(&random_filters(dice, most));
    }
    sealed(&lines)
}

pub fn flat_profile(rate: Rate) -> Tuning {
    let tuning = Tuning::load(Ok(sealed("step 100\n")), rate);
    assert!(tuning.outcome().is_ok());
    tuning
}

pub fn unprofiled(rate: Rate) -> Tuning {
    Tuning::load(Err(Refusal::Missing), rate)
}

pub fn ceiling(db: i32) -> Ceiling {
    Ceiling::new(db).unwrap()
}

pub fn cool(tuning: Tuning, db: i32, start: Start, now: Instant) -> Engine {
    let mut engine = Engine::new(tuning, ceiling(db));
    engine.set_temperature(Some(25.0), now);
    engine.begin(start, now);
    engine
}

pub fn mono(engine: &mut Engine, now: Instant, input: &[f32]) -> Vec<f32> {
    let mut pcm = input.to_vec();
    engine.process(&mut pcm, Layout::Mono, now).unwrap();
    pcm
}

pub fn full_scale(engine: &Engine) -> f64 {
    f64::from(engine.ceiling().limit()) / 32_768.0
}

pub fn sine(rate: Rate, hz: f64, level: f64, frames: usize) -> Vec<f32> {
    let step = std::f64::consts::TAU * hz / rate.hz();
    (0..frames)
        .map(|n| (level * (step * n as f64).sin()) as f32)
        .collect()
}

pub fn magnitude(rate: Rate, hz: f64, samples: &[f32]) -> f64 {
    let step = std::f64::consts::TAU * hz / rate.hz();
    let (mut re, mut im, mut weight) = (0.0, 0.0, 0.0);
    for (n, sample) in samples.iter().enumerate() {
        let window = 0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / samples.len() as f64).cos();
        let (sin, cos) = (step * n as f64).sin_cos();
        re += f64::from(*sample) * window * cos;
        im += f64::from(*sample) * window * sin;
        weight += window;
    }
    2.0 * re.hypot(im) / weight
}

pub fn root_mean_square(samples: &[f32]) -> f64 {
    let sum: f64 = samples.iter().map(|x| f64::from(*x).powi(2)).sum();
    (sum / samples.len() as f64).sqrt()
}
