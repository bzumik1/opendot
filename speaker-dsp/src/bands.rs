use crate::{
    biquad::{Lanes, split_high, split_low, split_phase},
    limiter::Limiter,
};

pub const SPLITS: [f64; 3] = [250.0, 1_000.0, 4_000.0];
pub const PIECE: usize = 128;
const LOOK_AHEAD_SECONDS: f64 = 0.005;
const RELEASE_SECONDS: [f64; 4] = [0.2, 0.1, 0.1, 0.05];

pub struct Crossover {
    middle: [Lanes<2>; 2],
    phase: Lanes<2>,
    outer: [Lanes<4>; 2],
}

impl Crossover {
    pub fn new(rate: f64) -> Self {
        let [first, second, third] = SPLITS;
        Self {
            middle: [Lanes::new([split_low(rate, second), split_high(rate, second)]); 2],
            phase: Lanes::new([split_phase(rate, third), split_phase(rate, first)]),
            outer: [Lanes::new([
                split_low(rate, first),
                split_high(rate, first),
                split_low(rate, third),
                split_high(rate, third),
            ]); 2],
        }
    }

    pub fn split(&mut self, input: &[f64], bands: &mut [[f64; 4]]) {
        let (mut middle, mut phase) = (self.middle, self.phase);
        for (x, bands) in input.iter().zip(&mut *bands) {
            let halves = middle.iter_mut().fold([*x; 2], |x, section| section.run(x));
            let [low, high] = phase.run(halves);
            *bands = [low, low, high, high];
        }
        (self.middle, self.phase) = (middle, phase);
        let mut outer = self.outer;
        for bands in bands {
            *bands = outer.iter_mut().fold(*bands, |x, section| section.run(x));
        }
        self.outer = outer;
    }

    pub fn clear(&mut self) {
        self.middle.iter_mut().for_each(Lanes::clear);
        self.phase.clear();
        self.outer.iter_mut().for_each(Lanes::clear);
    }

    pub fn settle(&mut self) {
        self.middle.iter_mut().for_each(Lanes::settle);
        self.phase.settle();
        self.outer.iter_mut().for_each(Lanes::settle);
    }

    pub fn sound(&self) -> bool {
        self.middle.iter().all(Lanes::sound)
            && self.phase.sound()
            && self.outer.iter().all(Lanes::sound)
    }
}

pub struct Bands {
    crossover: Crossover,
    limiter: Limiter<4>,
}

impl Bands {
    pub fn new(rate: f64, thresholds: [f64; 4]) -> Self {
        let window = (rate * LOOK_AHEAD_SECONDS) as usize;
        Self {
            crossover: Crossover::new(rate),
            limiter: Limiter::new(
                thresholds,
                window,
                RELEASE_SECONDS.map(|seconds| rate * seconds),
            ),
        }
    }

    pub fn latency(&self) -> usize {
        self.limiter.latency()
    }

    pub fn run_block(&mut self, block: &mut [f64]) {
        for piece in block.chunks_mut(PIECE) {
            let mut buffer = [[0.0; 4]; PIECE];
            let Some(bands) = buffer.get_mut(..piece.len()) else {
                piece.fill(0.0);
                continue;
            };
            self.crossover.split(piece, bands);
            self.limiter.run_block(bands);
            for (sum, [low, low_mid, high_mid, high]) in piece.iter_mut().zip(bands) {
                *sum = *low + (*low_mid + *high_mid + *high);
            }
        }
    }

    pub fn clear(&mut self) {
        self.crossover.clear();
        self.limiter.clear();
    }

    pub fn settle(&mut self) {
        self.crossover.settle();
    }

    pub fn sound(&self) -> bool {
        self.crossover.sound()
    }

    #[cfg(test)]
    pub fn poison(&mut self, which: usize) {
        match which {
            0..4 => self.limiter.poison(which),
            4..12 => self.crossover.middle[(which - 4) / 4].poison((which - 4) % 4),
            12..16 => self.crossover.phase.poison(which - 12),
            _ => self.crossover.outer[(which - 16) / 8].poison((which - 16) % 8),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn tone(rate: f64, hz: f64, gains: [f64; 4]) -> f64 {
        let mut crossover = Crossover::new(rate);
        let (mut re, mut im) = (0.0, 0.0);
        let settle = rate as usize / 5;
        let cycles = (hz * 0.2).ceil();
        let frames = (cycles * rate / hz).round() as usize;
        for n in 0..settle + frames {
            let phase = TAU * hz * n as f64 / rate;
            let mut bands = [[0.0; 4]];
            crossover.split(&[phase.sin()], &mut bands);
            let sum: f64 = bands
                .as_flattened()
                .iter()
                .zip(gains)
                .map(|(band, gain)| band * gain)
                .sum();
            if n >= settle {
                re += sum * phase.sin();
                im += sum * phase.cos();
            }
        }
        2.0 * re.hypot(im) / frames as f64
    }

    #[test]
    fn equal_gains_are_flat_and_unequal_gains_never_add_up() {
        let tones = [
            60.0, 125.0, 250.0, 350.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 9_000.0,
        ];
        for rate in [48_000.0, 96_000.0] {
            for hz in tones {
                let flat = tone(rate, hz, [1.0; 4]);
                assert!((flat - 1.0).abs() < 1e-3, "{rate} {hz} {flat}");
                for gains in [
                    [0.1, 1.0, 0.1, 1.0],
                    [1.0, 0.1, 1.0, 0.1],
                    [0.3, 0.6, 1.0, 0.2],
                    [0.0, 0.5, 0.5, 0.0],
                    [1.0, 1.0, 0.0, 0.0],
                ] {
                    let highest = gains.into_iter().fold(0.0, f64::max);
                    let level = tone(rate, hz, gains);
                    assert!(level <= highest * 1.001, "{rate} {hz} {gains:?} {level}");
                }
            }
        }
    }
}
