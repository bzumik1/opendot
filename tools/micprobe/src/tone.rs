use crate::level::db_amplitude;
use std::f64::consts::PI;

pub fn hann(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * (i as f64 + 0.5) / n as f64).cos())
        .collect()
}

pub fn sine_rms_dbfs(x: &[f64], rate: u32, hz: f64) -> f64 {
    if x.is_empty() {
        return db_amplitude(0.0);
    }
    let w = hann(x.len());
    let step = 2.0 * PI * hz / f64::from(rate);
    let (mut re, mut im) = (0.0, 0.0);
    for (i, (v, wi)) in x.iter().zip(&w).enumerate() {
        let p = step * i as f64;
        re += v * wi * p.cos();
        im -= v * wi * p.sin();
    }
    let amplitude = 2.0 * (re * re + im * im).sqrt() / w.iter().sum::<f64>();
    db_amplitude(amplitude / 2f64.sqrt())
}
