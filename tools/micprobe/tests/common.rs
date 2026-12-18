#![allow(dead_code)]

use micprobe::frame::Capture;

pub fn sine(rate: u32, hz: f64, rms_dbfs: f64, frames: usize) -> Vec<f64> {
    let a = 10f64.powf(rms_dbfs / 20.0) * 2f64.sqrt();
    (0..frames)
        .map(|i| a * (2.0 * std::f64::consts::PI * hz * i as f64 / f64::from(rate)).sin())
        .collect()
}

pub fn chunks(cap: &Capture, size: usize) -> Vec<Vec<Vec<i32>>> {
    let mut out = Vec::new();
    let mut f = 0;
    while f < cap.frames() {
        let end = (f + size).min(cap.frames());
        out.push(cap.slice(f, end).channels);
        f = end;
    }
    out
}
