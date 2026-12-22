use crate::{config::Config, fft::Complex, window::kaiser};
use std::f64::consts::{PI, TAU};

pub const BASEBAND_HZ: u32 = 3_000;
const MAX_TAPS: usize = 480;
const TAPS_PER_STEP: usize = 15;
const BETA: f64 = 7.857;

#[derive(Clone, Debug)]
pub struct Demodulator<const C: usize> {
    taps: [f32; MAX_TAPS],
    length: usize,
    history: [[Complex; 2 * MAX_TAPS]; C],
    at: usize,
    decimation: usize,
    left: usize,
    phase: f64,
    step: f64,
}

impl<const C: usize> Demodulator<C> {
    pub fn new(config: &Config) -> Self {
        let decimation = (config.rate().hz() / BASEBAND_HZ) as usize;
        let length = decimation * TAPS_PER_STEP;
        let mut taps = [0.0; MAX_TAPS];
        let mut sum = 0.0;
        let tap = |index: usize| {
            let t = index as f64 - (length - 1) as f64 / 2.0;
            let x = PI * t / decimation as f64;
            let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
            sinc * kaiser(index, length, BETA)
        };
        for index in 0..length {
            sum += tap(index);
        }
        for (index, value) in taps.iter_mut().enumerate().take(length) {
            *value = (tap(index) / sum) as f32;
        }
        Self {
            taps,
            length,
            history: [[[0.0; 2]; 2 * MAX_TAPS]; C],
            at: 0,
            decimation,
            left: decimation,
            phase: 0.0,
            step: TAU * f64::from(config.carrier_hz()) / f64::from(config.rate().hz()),
        }
    }

    pub fn reset(&mut self) {
        self.history = [[[0.0; 2]; 2 * MAX_TAPS]; C];
        self.at = 0;
        self.left = self.decimation;
        self.phase = 0.0;
    }

    pub fn push(&mut self, frame: &[f32; C]) -> Option<[Complex; C]> {
        let (sin, cos) = self.phase.sin_cos();
        let (sin, cos) = (sin as f32, cos as f32);
        self.phase += self.step;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        for (history, sample) in self.history.iter_mut().zip(frame) {
            let mixed = [sample * cos, -sample * sin];
            history[self.at] = mixed;
            history[self.at + self.length] = mixed;
        }
        self.at = (self.at + 1) % self.length;
        self.left -= 1;
        if self.left > 0 {
            return None;
        }
        self.left = self.decimation;
        let taps = &self.taps[..self.length];
        Some(std::array::from_fn(|channel| {
            let recent = &self.history[channel][self.at..self.at + self.length];
            let mut sum = [0.0f32; 2];
            for (tap, value) in taps.iter().zip(recent) {
                sum[0] += tap * value[0];
                sum[1] += tap * value[1];
            }
            [2.0 * sum[0], 2.0 * sum[1]]
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Rate;

    fn response(rate: Rate, offset: f64) -> f64 {
        let config = Config::standard(rate);
        let mut demodulator = Demodulator::<1>::new(&config);
        let hz = f64::from(config.carrier_hz()) + offset;
        let mut peak = 0.0f64;
        for n in 0..rate.hz() / 4 {
            let t = f64::from(n) / f64::from(rate.hz());
            let sample = (TAU * (hz * t).fract()).sin() as f32;
            if let Some([[re, im]]) = demodulator.push(&[sample])
                && n > rate.hz() / 8
            {
                peak = peak.max(f64::from(re).hypot(f64::from(im)));
            }
        }
        20.0 * peak.log10()
    }

    #[test]
    fn the_doppler_and_guard_bands_pass_and_the_rest_is_stopped() {
        for rate in Rate::ALL {
            for offset in [-880.0, -430.0, -15.0, 0.0, 15.0, 430.0, 880.0] {
                assert!(response(rate, offset).abs() < 0.1, "{rate:?} {offset}");
            }
            for offset in [-20_000.0, -9_000.0, -3_000.0, -2_100.0, 2_100.0, 2_900.0] {
                assert!(response(rate, offset) < -78.0, "{rate:?} {offset}");
            }
        }
    }
}
