use crate::{
    biquad::{Cascade, split_high, split_low, split_phase},
    limiter::Limiter,
};

pub const SPLITS: [f64; 3] = [250.0, 1_000.0, 4_000.0];
pub const PIECE: usize = 128;
const LOOK_AHEAD_SECONDS: f64 = 0.005;
const RELEASE_SECONDS: [f64; 4] = [0.2, 0.1, 0.1, 0.05];

struct Splitter {
    low: Cascade<2>,
    high: Cascade<2>,
}

impl Splitter {
    fn new(rate: f64, hz: f64) -> Self {
        Self {
            low: Cascade::new([split_low(rate, hz); 2]),
            high: Cascade::new([split_high(rate, hz); 2]),
        }
    }

    fn split(&mut self, low: &mut [f64], high: &mut [f64]) {
        high.copy_from_slice(low);
        self.low.run_block(low);
        self.high.run_block(high);
    }
}

pub struct Crossover {
    middle: Splitter,
    lower: Splitter,
    upper: Splitter,
    lower_phase: Cascade<1>,
    upper_phase: Cascade<1>,
}

impl Crossover {
    pub fn new(rate: f64) -> Self {
        let [first, second, third] = SPLITS;
        Self {
            middle: Splitter::new(rate, second),
            lower: Splitter::new(rate, first),
            upper: Splitter::new(rate, third),
            lower_phase: Cascade::new([split_phase(rate, third)]),
            upper_phase: Cascade::new([split_phase(rate, first)]),
        }
    }

    pub fn split(&mut self, bands: [&mut [f64]; 4]) {
        let [first, second, third, fourth] = bands;
        self.middle.split(first, third);
        self.lower_phase.run_block(first);
        self.upper_phase.run_block(third);
        self.lower.split(first, second);
        self.upper.split(third, fourth);
    }

    fn pairs(&mut self) -> [&mut Cascade<2>; 6] {
        [
            &mut self.middle.low,
            &mut self.middle.high,
            &mut self.lower.low,
            &mut self.lower.high,
            &mut self.upper.low,
            &mut self.upper.high,
        ]
    }

    pub fn clear(&mut self) {
        self.pairs().into_iter().for_each(Cascade::clear);
        self.lower_phase.clear();
        self.upper_phase.clear();
    }

    pub fn settle(&mut self) {
        self.pairs().into_iter().for_each(Cascade::settle);
        self.lower_phase.settle();
        self.upper_phase.settle();
    }

    pub fn sound(&mut self) -> bool {
        self.pairs().into_iter().all(|pair| pair.sound())
            && self.lower_phase.sound()
            && self.upper_phase.sound()
    }
}

pub struct Bands {
    crossover: Crossover,
    limiters: [Limiter; 4],
}

impl Bands {
    pub fn new(rate: f64, thresholds: [f64; 4]) -> Self {
        let window = (rate * LOOK_AHEAD_SECONDS) as usize;
        let mut releases = RELEASE_SECONDS.into_iter();
        Self {
            crossover: Crossover::new(rate),
            limiters: thresholds.map(|threshold| {
                Limiter::new(threshold, window, rate * releases.next().unwrap_or(0.2))
            }),
        }
    }

    pub fn latency(&self) -> usize {
        let [first, ..] = &self.limiters;
        first.latency()
    }

    pub fn run_block(&mut self, block: &mut [f64]) {
        for piece in block.chunks_mut(PIECE) {
            let mut buffers = [[0.0; PIECE]; 3];
            let [second, third, fourth] = &mut buffers;
            let frames = piece.len();
            let (Some(second), Some(third), Some(fourth)) = (
                second.get_mut(..frames),
                third.get_mut(..frames),
                fourth.get_mut(..frames),
            ) else {
                piece.fill(0.0);
                continue;
            };
            self.crossover.split([piece, second, third, fourth]);
            let [low, low_mid, high_mid, high] = &mut self.limiters;
            low.run_block(piece);
            low_mid.run_block(second);
            high_mid.run_block(third);
            high.run_block(fourth);
            for (((sum, second), third), fourth) in
                piece.iter_mut().zip(second).zip(third).zip(fourth)
            {
                *sum += *second + *third + *fourth;
            }
        }
    }

    pub fn clear(&mut self) {
        self.crossover.clear();
        self.limiters.iter_mut().for_each(Limiter::clear);
    }

    pub fn settle(&mut self) {
        self.crossover.settle();
    }

    pub fn sound(&mut self) -> bool {
        self.crossover.sound()
    }

    #[cfg(test)]
    pub fn poison(&mut self, which: usize) {
        match which {
            0..4 => self.limiters[which].poison(),
            4..10 => self.crossover.pairs()[which - 4].poison(),
            10 => self.crossover.lower_phase.poison(),
            _ => self.crossover.upper_phase.poison(),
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
            let mut bands = [[phase.sin()], [0.0], [0.0], [0.0]];
            crossover.split(bands.each_mut().map(|band| &mut band[..]));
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
