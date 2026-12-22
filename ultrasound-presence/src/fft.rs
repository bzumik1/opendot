use std::f64::consts::TAU;

pub const POINTS: usize = 1_024;
pub type Complex = [f32; 2];

#[derive(Clone, Debug)]
pub struct Fft {
    twiddles: [Complex; POINTS / 2],
}

impl Fft {
    pub fn new() -> Self {
        Self {
            twiddles: std::array::from_fn(|k| {
                let (sin, cos) = (TAU * k as f64 / POINTS as f64).sin_cos();
                [cos as f32, -sin as f32]
            }),
        }
    }

    pub fn run(&self, data: &mut [Complex; POINTS]) {
        let shift = usize::BITS - POINTS.trailing_zeros();
        for index in 0..POINTS {
            let other = index.reverse_bits() >> shift;
            if other > index {
                data.swap(index, other);
            }
        }
        let mut half = 1;
        while half < POINTS {
            let stride = POINTS / 2 / half;
            for block in data.chunks_exact_mut(2 * half) {
                let (low, high) = block.split_at_mut(half);
                for ((a, b), w) in low
                    .iter_mut()
                    .zip(high)
                    .zip(self.twiddles.iter().step_by(stride))
                {
                    let turned = [b[0] * w[0] - b[1] * w[1], b[0] * w[1] + b[1] * w[0]];
                    *b = [a[0] - turned[0], a[1] - turned[1]];
                    *a = [a[0] + turned[0], a[1] + turned[1]];
                }
            }
            half *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_lands_in_its_own_bin() {
        let fft = Fft::new();
        for bin in [0, 1, 37, 512, 1_000, 1_023] {
            let mut data: [Complex; POINTS] = std::array::from_fn(|n| {
                let (sin, cos) = (TAU * ((bin * n) % POINTS) as f64 / POINTS as f64).sin_cos();
                [cos as f32, sin as f32]
            });
            fft.run(&mut data);
            for (k, [re, im]) in data.into_iter().enumerate() {
                let expected = if k == bin { POINTS as f32 } else { 0.0 };
                assert!((re - expected).abs() < 0.01 && im.abs() < 0.01, "{bin} {k}");
            }
        }
    }
}
