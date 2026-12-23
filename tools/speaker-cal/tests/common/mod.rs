#![allow(dead_code)]

use opendot_speaker_dsp::{Coefficients, decibels};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct Dice(pub u64);

impl Dice {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn below(&mut self, end: usize) -> usize {
        (self.next() >> 16) as usize % end
    }
}

pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("speaker-cal-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn log_grid(from: f64, to: f64, per_octave: f64) -> Vec<f64> {
    (0..)
        .map(|k| from * 2f64.powf(f64::from(k) / per_octave))
        .take_while(|hz| *hz <= to)
        .collect()
}

pub fn resonances(bumps: &[(f64, f64, f64)]) -> Vec<(f64, f64)> {
    log_grid(20.0, 20_000.0, 12.0)
        .into_iter()
        .map(|hz| {
            let db = bumps
                .iter()
                .map(|(centre, gain, q)| {
                    decibels(
                        Coefficients::peak(96_000.0, *centre, *gain, *q).response(96_000.0, hz),
                    )
                })
                .sum::<f64>();
            (hz, 80.0 + db)
        })
        .collect()
}

pub fn csv(points: &[(f64, f64)]) -> String {
    let mut text = String::from("Freq(Hz),SPL(dB)\n");
    for (hz, db) in points {
        text.push_str(&format!("{hz:.3},{db:.3}\n"));
    }
    text
}

pub fn draft(lines: &str) -> String {
    format!("opendot-speaker-profile 1\namplifier max98396\nsource measured\nstep 100\n{lines}")
}

pub fn local(lines: &str) -> String {
    draft(lines).replace("source measured", "source device-local")
}
