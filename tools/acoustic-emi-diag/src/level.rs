use crate::fft::{Fft, largest_power, segments};

pub const FULL_SCALE_SINE: f64 = 0.5;
pub const CALIBRATOR_DB: f64 = 94.0;
const FRAMES_PER_SECOND: usize = 10;

pub fn dbfs(power: f64) -> Option<f64> {
    (power > 0.0).then(|| 10.0 * (power / FULL_SCALE_SINE).log10())
}

pub fn amplitude_dbfs(amplitude: f64) -> Option<f64> {
    (amplitude > 0.0).then(|| 20.0 * amplitude.log10())
}

pub fn power(samples: &[f64]) -> f64 {
    samples.iter().map(|x| x * x).sum::<f64>() / samples.len().max(1) as f64
}

pub fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let middle = values.len() / 2;
    let odd = values.len() % 2 == 1;
    let (below, upper, _) = values.select_nth_unstable_by(middle, f64::total_cmp);
    if odd {
        return *upper;
    }
    (below.iter().copied().fold(f64::MIN, f64::max) + *upper) / 2.0
}

pub fn remove_mean(samples: &mut [f64]) -> f64 {
    let mean = samples.iter().sum::<f64>() / samples.len().max(1) as f64;
    for sample in samples {
        *sample -= mean;
    }
    mean
}

pub fn quiet_power(samples: &[f64], rate: u32) -> f64 {
    let frame = rate as usize / FRAMES_PER_SECOND;
    let mut powers: Vec<f64> = samples.chunks_exact(frame).map(power).collect();
    median(&mut powers)
}

pub fn a_weight(hertz: f64) -> f64 {
    let f2 = hertz * hertz;
    let gain = 12_194f64.powi(2) * f2 * f2
        / ((f2 + 20.6f64.powi(2))
            * ((f2 + 107.7f64.powi(2)) * (f2 + 737.9f64.powi(2))).sqrt()
            * (f2 + 12_194f64.powi(2)));
    gain * gain * 10f64.powf(0.2)
}

pub fn a_weighted_quiet_power(samples: &[f64], rate: u32) -> f64 {
    let size = largest_power(rate as usize / 2).min(largest_power(samples.len()));
    let mut fft = Fft::new(size);
    let weights: Vec<f64> = (0..fft.bins())
        .map(|k| a_weight(k as f64 * f64::from(rate) / size as f64))
        .collect();
    let mut powers: Vec<f64> = segments(samples.len(), size)
        .map(|at| {
            let mut sum = 0.0;
            fft.powers(&samples[at..at + size], |k, power| {
                sum += power * weights[k]
            });
            sum
        })
        .collect();
    median(&mut powers)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clipping {
    pub samples: u64,
    pub longest_run: u64,
    pub ratio: f64,
}

pub fn clipping(samples: &[f64], limit: f64) -> Clipping {
    let mut found = Clipping::default();
    let mut run = 0;
    for sample in samples {
        run = if sample.abs() >= limit { run + 1 } else { 0 };
        found.samples += u64::from(run > 0);
        found.longest_run = found.longest_run.max(run);
    }
    found.ratio = found.samples as f64 / samples.len().max(1) as f64;
    found
}
