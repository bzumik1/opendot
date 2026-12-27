use crate::wipe::Wiped;
use std::f64::consts::PI;

pub const VOICE_TAPS: usize = 241;
pub const VOICE_CUTOFF_HZ: f64 = 8000.0;
pub const VOICE_BETA: f64 = 7.0;
const SIDE_BY_SIDE: usize = 4;

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..200 {
        term *= q / (k as f64 * k as f64);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

pub fn kaiser_lowpass(taps: usize, cutoff_hz: f64, rate: f64, beta: f64) -> Vec<f64> {
    let m = (taps - 1) as f64;
    let fc = cutoff_hz / rate;
    let i0b = bessel_i0(beta);
    let mut h: Vec<f64> = (0..taps)
        .map(|i| {
            let t = i as f64 - m / 2.0;
            let sinc = if t == 0.0 {
                2.0 * fc
            } else {
                (2.0 * PI * fc * t).sin() / (PI * t)
            };
            let r = 2.0 * i as f64 / m - 1.0;
            sinc * bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / i0b
        })
        .collect();
    let dc: f64 = h.iter().sum();
    for v in &mut h {
        *v /= dc;
    }
    h
}

#[derive(Clone, Debug)]
pub struct Decimator {
    taps: Vec<f64>,
    factor: usize,
    history: Vec<f64>,
    count: u64,
    extended: Vec<f64>,
}

impl Decimator {
    pub fn new(taps: Vec<f64>, factor: usize) -> Decimator {
        let history = vec![0.0; taps.len() - 1];
        Decimator {
            taps,
            factor,
            history,
            count: 0,
            extended: Vec::new(),
        }
    }

    pub fn to_voice(input_rate: u32) -> Option<Decimator> {
        let voice = crate::frame::VOICE_RATE;
        if !input_rate.is_multiple_of(voice) || input_rate < voice {
            return None;
        }
        let taps = kaiser_lowpass(
            VOICE_TAPS,
            VOICE_CUTOFF_HZ,
            f64::from(input_rate),
            VOICE_BETA,
        );
        Some(Decimator::new(taps, (input_rate / voice) as usize))
    }

    pub fn clear_history(&mut self) {
        self.history.fill(0.0);
    }

    pub fn restart(&mut self) {
        self.clear_history();
        self.count = 0;
    }

    pub fn phase(&self) -> usize {
        (self.count % self.factor as u64) as usize
    }

    pub fn factor(&self) -> usize {
        self.factor
    }

    pub fn input_delay(&self) -> usize {
        (self.taps.len() - 1) / 2
    }

    pub fn process(&mut self, x: &[f64], out: &mut Vec<f64>) {
        let hist = self.history.len();
        let phase = self.phase();
        let extended = Wiped(&mut self.extended);
        let ext = &mut *extended.0;
        ext.clear();
        ext.reserve(hist + x.len());
        ext.extend_from_slice(&self.history);
        ext.extend_from_slice(x);
        let mut pos = hist + self.factor - 1 - phase;
        while pos + (SIDE_BY_SIDE - 1) * self.factor < ext.len() {
            out.extend_from_slice(&filter::<SIDE_BY_SIDE>(&self.taps, self.factor, ext, pos));
            pos += SIDE_BY_SIDE * self.factor;
        }
        while pos < ext.len() {
            out.extend_from_slice(&filter::<1>(&self.taps, self.factor, ext, pos));
            pos += self.factor;
        }
        self.count += x.len() as u64;
        self.history.copy_from_slice(&ext[ext.len() - hist..]);
    }

    pub fn run(&mut self, x: &[f64]) -> Vec<f64> {
        let mut out = Vec::with_capacity(x.len() / self.factor + 1);
        self.process(x, &mut out);
        out
    }
}

fn filter<const N: usize>(taps: &[f64], factor: usize, ext: &[f64], first: usize) -> [f64; N] {
    let length = taps.len();
    let windows: [&[f64]; N] = std::array::from_fn(|lane| {
        let end = first + lane * factor + 1;
        &ext[end - length..end]
    });
    let mut sums = [-0.0; N];
    for (tap, at) in taps.iter().zip((0..length).rev()) {
        for (sum, window) in sums.iter_mut().zip(&windows) {
            *sum += tap * window[at];
        }
    }
    sums
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::Rng;

    fn one_sum_after_another(d: &mut Decimator, x: &[f64]) -> Vec<f64> {
        let hist = d.history.len();
        let mut ext = d.history.clone();
        ext.extend_from_slice(x);
        let mut out = Vec::new();
        for (j, _) in x.iter().enumerate() {
            let g = d.count + j as u64;
            if !(g + 1).is_multiple_of(d.factor as u64) {
                continue;
            }
            let pos = hist + j;
            out.push(
                d.taps
                    .iter()
                    .enumerate()
                    .map(|(k, t)| t * ext[pos - k])
                    .sum(),
            );
        }
        d.count += x.len() as u64;
        d.history.copy_from_slice(&ext[ext.len() - hist..]);
        out
    }

    fn bits(samples: &[f64]) -> Vec<u64> {
        samples.iter().map(|v| v.to_bits()).collect()
    }

    type Signal = fn(&mut Rng) -> f64;

    const SIGNALS: [(&str, Signal); 6] = [
        ("random", |r| r.uniform()),
        ("full scale", |r| if r.uniform() < 0.0 { -1.0 } else { 1.0 }),
        ("silence", |_| 0.0),
        ("negative zero", |_| -0.0),
        ("denormal", |r| r.uniform() * f64::MIN_POSITIVE),
        ("smallest", |r| f64::from_bits(1).copysign(r.uniform())),
    ];

    const BLOCKS: [usize; 20] = [
        1920, 1, 1, 1, 2, 5, 6, 7, 0, 11, 23, 24, 25, 239, 240, 241, 997, 1, 959, 13,
    ];

    #[test]
    fn nothing_but_the_history_stays_after_a_block() {
        let mut d = Decimator::to_voice(96_000).unwrap();
        for frames in [1920, 7, 960] {
            d.run(&vec![1.0; frames]);
            assert!(d.extended.iter().all(|&v| v == 0.0));
            assert!(d.extended.capacity() >= 1920);
        }
    }

    #[test]
    fn every_output_has_the_bits_of_one_sum_after_another() {
        for factor in [1, 2, 3, 6] {
            for length in [1, 2, 7, VOICE_TAPS] {
                let taps = kaiser_lowpass(VOICE_TAPS, VOICE_CUTOFF_HZ, 96_000.0, VOICE_BETA);
                let taps = taps[(VOICE_TAPS - length) / 2..][..length].to_vec();
                for (name, signal) in SIGNALS {
                    let mut rng = Rng::new(5);
                    let mut now = Decimator::new(taps.clone(), factor);
                    let mut before = now.clone();
                    let mut outputs = 0;
                    for (index, &frames) in BLOCKS.iter().cycle().take(60).enumerate() {
                        match index {
                            27 => {
                                now.restart();
                                before.restart();
                            }
                            43 => {
                                now.clear_history();
                                before.clear_history();
                            }
                            _ => {}
                        }
                        let x: Vec<f64> = (0..frames).map(|_| signal(&mut rng)).collect();
                        let got = now.run(&x);
                        let want = one_sum_after_another(&mut before, &x);
                        let case = format!("{name}, {factor}, {length} taps, block {index}");
                        assert_eq!(bits(&got), bits(&want), "{case}");
                        assert_eq!(bits(&now.history), bits(&before.history), "{case}");
                        assert_eq!(now.phase(), before.phase(), "{case}");
                        outputs += got.len();
                    }
                    assert!(outputs > 100);
                }
            }
        }
    }
}
