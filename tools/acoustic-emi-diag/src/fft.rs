use std::f64::consts::PI;

pub struct Fft {
    size: usize,
    twiddles: Vec<(f64, f64)>,
    window: Vec<f64>,
    scale: f64,
    work: Vec<(f64, f64)>,
}

impl Fft {
    pub fn new(size: usize) -> Self {
        assert!(size.is_power_of_two() && size >= 4);
        let angle = |k: usize| 2.0 * PI * k as f64 / size as f64;
        let window: Vec<f64> = (0..size).map(|n| 0.5 - 0.5 * angle(n).cos()).collect();
        let energy: f64 = window.iter().map(|w| w * w).sum();
        Self {
            size,
            twiddles: (0..size / 2)
                .map(|k| (angle(k).cos(), -angle(k).sin()))
                .collect(),
            window,
            scale: 2.0 / (size as f64 * energy),
            work: vec![(0.0, 0.0); size],
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn bins(&self) -> usize {
        self.size / 2
    }

    pub fn powers(&mut self, samples: &[f64], mut each: impl FnMut(usize, f64)) {
        assert_eq!(samples.len(), self.size);
        let shift = usize::BITS - self.size.trailing_zeros();
        for (n, (sample, window)) in samples.iter().zip(&self.window).enumerate() {
            self.work[n.reverse_bits() >> shift] = (sample * window, 0.0);
        }
        let mut half = 1;
        while half < self.size {
            let step = self.size / (2 * half);
            for block in self.work.chunks_exact_mut(2 * half) {
                let (low, high) = block.split_at_mut(half);
                for (k, (a, b)) in low.iter_mut().zip(high).enumerate() {
                    let (c, s) = self.twiddles[k * step];
                    let turned = (b.0 * c - b.1 * s, b.0 * s + b.1 * c);
                    *b = (a.0 - turned.0, a.1 - turned.1);
                    *a = (a.0 + turned.0, a.1 + turned.1);
                }
            }
            half *= 2;
        }
        for (k, (re, im)) in self.work[..self.size / 2].iter().enumerate().skip(1) {
            each(k, (re * re + im * im) * self.scale);
        }
    }
}

pub fn segments(length: usize, size: usize) -> impl Iterator<Item = usize> {
    (0..=length.saturating_sub(size)).step_by(size / 2)
}

pub fn largest_power(limit: usize) -> usize {
    1 << limit.max(4).ilog2()
}
