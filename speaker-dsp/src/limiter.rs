const UNIT: f64 = (1u64 << 40) as f64;

#[derive(Clone, Copy, Debug)]
struct Slot<const N: usize> {
    delayed: [f64; N],
    lowest: [f64; N],
    gain: [u64; N],
}

impl<const N: usize> Slot<N> {
    const OPEN: Self = Self {
        delayed: [0.0; N],
        lowest: [1.0; N],
        gain: [UNIT as u64; N],
    };
}

#[derive(Clone, Copy, Debug)]
struct Follower<const N: usize> {
    threshold: [f64; N],
    release: [f64; N],
    scale: f64,
    held: [f64; N],
    lowest: [f64; N],
    sum: [u64; N],
    cursor: usize,
}

pub struct Limiter<const N: usize> {
    follower: Follower<N>,
    slots: Box<[Slot<N>]>,
}

#[inline]
fn lower<const N: usize>(mut a: [f64; N], b: [f64; N]) -> [f64; N] {
    for (a, b) in a.iter_mut().zip(b) {
        *a = a.min(b);
    }
    a
}

impl<const N: usize> Follower<N> {
    #[inline]
    fn run(&mut self, slots: &mut [Slot<N>], x: [f64; N]) -> [f64; N] {
        let mut wanted = self.threshold;
        for (wanted, x) in wanted.iter_mut().zip(x) {
            *wanted = (*wanted / x.abs()).min(1.0);
        }
        self.lowest = lower(self.lowest, wanted);
        let next = self.cursor + 1;
        let earlier = slots.get(next).map_or([1.0; N], |slot| slot.lowest);
        let lowest = lower(earlier, self.lowest);
        for ((held, release), lowest) in self.held.iter_mut().zip(self.release).zip(lowest) {
            *held = lowest.min(*held + (1.0 - *held) * release);
        }
        let gain = self.held.map(|held| (held * UNIT) as u64);
        if let Some(slot) = slots.get_mut(self.cursor) {
            for ((sum, old), new) in self.sum.iter_mut().zip(slot.gain).zip(gain) {
                *sum = *sum - old + new;
            }
            *slot = Slot {
                delayed: x,
                lowest: wanted,
                gain,
            };
        }
        self.cursor = next;
        if next >= slots.len() {
            self.turn(slots);
        }
        let mut output = slots.get(self.cursor).map_or([0.0; N], |slot| slot.delayed);
        for (output, sum) in output.iter_mut().zip(self.sum) {
            *output *= sum as f64 * self.scale;
        }
        output
    }

    fn turn(&mut self, slots: &mut [Slot<N>]) {
        let mut lowest = [1.0; N];
        for slot in slots.iter_mut().rev() {
            lowest = lower(lowest, slot.lowest);
            slot.lowest = lowest;
        }
        self.lowest = [1.0; N];
        self.cursor = 0;
    }
}

impl<const N: usize> Limiter<N> {
    pub fn new(threshold: [f64; N], window: usize, release_frames: [f64; N]) -> Self {
        let window = window.max(1);
        Self {
            follower: Follower {
                threshold,
                release: release_frames.map(|frames| 1.0 - (-1.0 / frames.max(1.0)).exp()),
                scale: 1.0 / (UNIT * window as f64),
                held: [1.0; N],
                lowest: [1.0; N],
                sum: [UNIT as u64 * window as u64; N],
                cursor: 0,
            },
            slots: vec![Slot::OPEN; window].into(),
        }
    }

    pub fn latency(&self) -> usize {
        self.slots.len() - 1
    }

    pub fn clear(&mut self) {
        self.slots.fill(Slot::OPEN);
        self.follower = Follower {
            held: [1.0; N],
            lowest: [1.0; N],
            sum: [UNIT as u64 * self.slots.len() as u64; N],
            cursor: 0,
            ..self.follower
        };
    }

    pub fn run_block(&mut self, block: &mut [[f64; N]]) {
        let mut follower = self.follower;
        for x in block {
            *x = follower.run(&mut self.slots, *x);
        }
        self.follower = follower;
    }

    #[cfg(test)]
    pub fn poison(&mut self, lane: usize) {
        for slot in &mut self.slots {
            slot.delayed[lane] = f64::NAN;
        }
    }
}

#[cfg(test)]
impl Limiter<1> {
    pub fn run(&mut self, x: f64) -> f64 {
        let mut block = [[x]];
        self.run_block(&mut block);
        block[0][0]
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
                let mut limiter = Limiter::new([threshold], window, [300.0]);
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
        let mut limiter = Limiter::new([0.5], 96, [1_000.0]);
        let input: Vec<f64> = (0..1_000).map(|n| 0.49 * (n as f64 * 0.1).sin()).collect();
        let output: Vec<f64> = input.iter().map(|x| limiter.run(*x)).collect();
        assert_eq!(limiter.latency(), 95);
        assert!(output[..95].iter().all(|y| *y == 0.0));
        assert_eq!(output[95..], input[..905]);
    }

    #[test]
    fn a_single_peak_is_met_by_exactly_its_gain() {
        let mut limiter = Limiter::new([0.25], 8, [1e9]);
        let mut highest: f64 = 0.0;
        for n in 0..64 {
            highest = highest.max(limiter.run(if n == 20 { 1.0 } else { 0.0 }));
        }
        assert!((highest - 0.25).abs() < 1e-9);
    }

    #[test]
    fn gain_returns_after_a_peak() {
        let mut limiter = Limiter::new([0.25], 8, [100.0]);
        limiter.run(1.0);
        let mut last = 0.0;
        for _ in 0..3_000 {
            last = limiter.run(0.2);
        }
        assert!((last - 0.2).abs() < 1e-9);
    }
}
