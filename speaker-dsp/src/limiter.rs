const UNIT: f64 = (1u64 << 40) as f64;

#[derive(Clone, Copy, Debug, Default)]
struct Mark {
    at: u64,
    gain: f64,
}

#[derive(Clone, Copy, Debug)]
struct Follower {
    threshold: f64,
    release: f64,
    scale: f64,
    held: f64,
    first: usize,
    count: usize,
    sum: u64,
    cursor: usize,
    clock: u64,
}

pub struct Limiter {
    follower: Follower,
    delay: Box<[f64]>,
    marks: Box<[Mark]>,
    gains: Box<[u64]>,
}

#[inline]
fn wrap(index: usize, window: usize) -> usize {
    if index >= window {
        index - window
    } else {
        index
    }
}

impl Follower {
    #[inline]
    fn lowest(&mut self, marks: &mut [Mark], gain: f64) -> f64 {
        let window = marks.len();
        if self.count > 0
            && marks
                .get(self.first)
                .is_some_and(|mark| mark.at + window as u64 <= self.clock)
        {
            self.first = wrap(self.first + 1, window);
            self.count -= 1;
        }
        while self.count > 0 {
            let last = wrap(self.first + self.count - 1, window);
            if marks.get(last).is_some_and(|mark| mark.gain < gain) {
                break;
            }
            self.count -= 1;
        }
        let next = wrap(self.first + self.count, window);
        if let Some(mark) = marks.get_mut(next) {
            *mark = Mark {
                at: self.clock,
                gain,
            };
            self.count += 1;
        }
        self.clock += 1;
        marks.get(self.first).map_or(0.0, |mark| mark.gain)
    }

    #[inline]
    fn run(&mut self, delay: &mut [f64], marks: &mut [Mark], gains: &mut [u64], x: f64) -> f64 {
        let size = x.abs();
        let wanted = if size > self.threshold {
            self.threshold / size
        } else {
            1.0
        };
        let lowest = self.lowest(marks, wanted);
        self.held = lowest.min(self.held + (1.0 - self.held) * self.release);
        let gain = (self.held * UNIT) as u64;
        if let Some(slot) = gains.get_mut(self.cursor) {
            self.sum = self.sum - *slot + gain;
            *slot = gain;
        }
        if let Some(slot) = delay.get_mut(self.cursor) {
            *slot = x;
        }
        self.cursor = wrap(self.cursor + 1, delay.len());
        delay
            .get(self.cursor)
            .map_or(0.0, |delayed| delayed * (self.sum as f64 * self.scale))
    }
}

impl Limiter {
    pub fn new(threshold: f64, window: usize, release_frames: f64) -> Self {
        let window = window.max(1);
        let mut limiter = Self {
            follower: Follower {
                threshold,
                release: 1.0 - (-1.0 / release_frames.max(1.0)).exp(),
                scale: 1.0 / (UNIT * window as f64),
                held: 1.0,
                first: 0,
                count: 0,
                sum: 0,
                cursor: 0,
                clock: 0,
            },
            delay: vec![0.0; window].into(),
            marks: vec![Mark::default(); window].into(),
            gains: vec![0; window].into(),
        };
        limiter.clear();
        limiter
    }

    pub fn latency(&self) -> usize {
        self.delay.len() - 1
    }

    pub fn clear(&mut self) {
        self.delay.fill(0.0);
        self.gains.fill(UNIT as u64);
        self.follower = Follower {
            held: 1.0,
            first: 0,
            count: 0,
            sum: UNIT as u64 * self.gains.len() as u64,
            cursor: 0,
            clock: 0,
            ..self.follower
        };
    }

    pub fn run_block(&mut self, block: &mut [f64]) {
        let mut follower = self.follower;
        for x in block {
            *x = follower.run(&mut self.delay, &mut self.marks, &mut self.gains, *x);
        }
        self.follower = follower;
    }

    #[cfg(test)]
    pub fn run(&mut self, x: f64) -> f64 {
        let mut block = [x];
        self.run_block(&mut block);
        block[0]
    }

    #[cfg(test)]
    pub fn poison(&mut self) {
        self.delay.fill(f64::NAN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPSILON: f64 = 1e-12;

    fn noise(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 53) as f64
    }

    #[test]
    fn no_peak_passes_the_threshold() {
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        for window in [1, 2, 3, 8, 96, 480] {
            for threshold in [0.01, 0.35, 0.7] {
                let mut limiter = Limiter::new(threshold, window, 300.0);
                for frame in 0..200_000u32 {
                    let spike = noise(&mut seed);
                    let x = match frame / 1_000 % 4 {
                        0 if spike > 0.99 => 40.0 * noise(&mut seed) - 20.0,
                        1 => 2.0 * spike - 1.0,
                        2 => 1.0,
                        3 if frame % 17 == 0 => -1.0,
                        _ => 0.0,
                    };
                    let y = limiter.run(x);
                    assert!(y.abs() <= threshold * (1.0 + EPSILON), "{window} {y}");
                }
            }
        }
    }

    #[test]
    fn quiet_sound_passes_unchanged_after_the_latency() {
        let mut limiter = Limiter::new(0.5, 96, 1_000.0);
        let input: Vec<f64> = (0..1_000).map(|n| 0.49 * (n as f64 * 0.1).sin()).collect();
        let output: Vec<f64> = input.iter().map(|x| limiter.run(*x)).collect();
        assert_eq!(limiter.latency(), 95);
        assert!(output[..95].iter().all(|y| *y == 0.0));
        assert_eq!(output[95..], input[..905]);
    }

    #[test]
    fn a_single_peak_is_met_by_exactly_its_gain() {
        let mut limiter = Limiter::new(0.25, 8, 1e9);
        let mut highest: f64 = 0.0;
        for n in 0..64 {
            highest = highest.max(limiter.run(if n == 20 { 1.0 } else { 0.0 }));
        }
        assert!((highest - 0.25).abs() < 1e-9);
    }

    #[test]
    fn gain_returns_after_a_peak() {
        let mut limiter = Limiter::new(0.25, 8, 100.0);
        limiter.run(1.0);
        let mut last = 0.0;
        for _ in 0..3_000 {
            last = limiter.run(0.2);
        }
        assert!((last - 0.2).abs() < 1e-9);
    }
}
