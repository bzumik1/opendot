use std::f64::consts::PI;

pub const VOICE_TAPS: usize = 241;
pub const VOICE_CUTOFF_HZ: f64 = 8000.0;
pub const VOICE_BETA: f64 = 7.0;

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
}

impl Decimator {
    pub fn new(taps: Vec<f64>, factor: usize) -> Decimator {
        let history = vec![0.0; taps.len() - 1];
        Decimator {
            taps,
            factor,
            history,
            count: 0,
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
        let mut ext = Vec::with_capacity(hist + x.len());
        ext.extend_from_slice(&self.history);
        ext.extend_from_slice(x);
        for (j, _) in x.iter().enumerate() {
            let g = self.count + j as u64;
            if !(g + 1).is_multiple_of(self.factor as u64) {
                continue;
            }
            let pos = hist + j;
            let y: f64 = self
                .taps
                .iter()
                .enumerate()
                .map(|(k, t)| t * ext[pos - k])
                .sum();
            out.push(y);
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
