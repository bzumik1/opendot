use std::f64::consts::{FRAC_1_SQRT_2, TAU};

pub const HIGH_PASS_HZ: f64 = 100.0;
const BUTTERWORTH: [f64; 2] = [0.541_196_100_146_197, 1.306_562_964_876_376_5];
const QUIET: f64 = 1e-30;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefficients {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

struct Angle {
    cos: f64,
    alpha: f64,
}

fn angle(rate: f64, hz: f64, q: f64) -> Angle {
    let (sin, cos) = (TAU * hz / rate).sin_cos();
    Angle {
        cos,
        alpha: sin / (2.0 * q),
    }
}

impl Coefficients {
    fn normal(b: [f64; 3], a: [f64; 3]) -> Self {
        let [b0, b1, b2] = b;
        let [a0, a1, a2] = a;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    pub fn high_pass(rate: f64, hz: f64, q: f64) -> Self {
        let Angle { cos, alpha } = angle(rate, hz, q);
        let half = (1.0 + cos) / 2.0;
        Self::normal(
            [half, -2.0 * half, half],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub fn low_pass(rate: f64, hz: f64, q: f64) -> Self {
        let Angle { cos, alpha } = angle(rate, hz, q);
        let half = (1.0 - cos) / 2.0;
        Self::normal(
            [half, 2.0 * half, half],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub fn all_pass(rate: f64, hz: f64, q: f64) -> Self {
        let Angle { cos, alpha } = angle(rate, hz, q);
        Self::normal(
            [1.0 - alpha, -2.0 * cos, 1.0 + alpha],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub fn peak(rate: f64, hz: f64, db: f64, q: f64) -> Self {
        let Angle { cos, alpha } = angle(rate, hz, q);
        let a = 10f64.powf(db / 40.0);
        Self::normal(
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        )
    }

    pub fn low_shelf(rate: f64, hz: f64, db: f64, q: f64) -> Self {
        let Angle { cos, alpha } = angle(rate, hz, q);
        let a = 10f64.powf(db / 40.0);
        let slope = 2.0 * a.sqrt() * alpha;
        let (up, down) = (a + 1.0, a - 1.0);
        Self::normal(
            [
                a * (up - down * cos + slope),
                2.0 * a * (down - up * cos),
                a * (up - down * cos - slope),
            ],
            [
                up + down * cos + slope,
                -2.0 * (down + up * cos),
                up + down * cos - slope,
            ],
        )
    }

    pub fn high_shelf(rate: f64, hz: f64, db: f64, q: f64) -> Self {
        let Angle { cos, alpha } = angle(rate, hz, q);
        let a = 10f64.powf(db / 40.0);
        let slope = 2.0 * a.sqrt() * alpha;
        let (up, down) = (a + 1.0, a - 1.0);
        Self::normal(
            [
                a * (up + down * cos + slope),
                -2.0 * a * (down + up * cos),
                a * (up + down * cos - slope),
            ],
            [
                up - down * cos + slope,
                2.0 * (down - up * cos),
                up - down * cos - slope,
            ],
        )
    }

    pub fn finite(&self) -> bool {
        [self.b0, self.b1, self.b2, self.a1, self.a2]
            .iter()
            .all(|value| value.is_finite())
    }

    pub fn pole_radius(&self) -> f64 {
        let discriminant = self.a1 * self.a1 - 4.0 * self.a2;
        if discriminant < 0.0 {
            self.a2.sqrt()
        } else {
            (self.a1.abs() + discriminant.sqrt()) / 2.0
        }
    }

    pub fn response(&self, rate: f64, hz: f64) -> f64 {
        let (sin, cos) = (TAU * hz / rate).sin_cos();
        let (sin2, cos2) = (2.0 * TAU * hz / rate).sin_cos();
        let size =
            |c0: f64, c1: f64, c2: f64| (c0 + c1 * cos + c2 * cos2).hypot(c1 * sin + c2 * sin2);
        size(self.b0, self.b1, self.b2) / size(1.0, self.a1, self.a2)
    }
}

pub fn high_pass(rate: f64) -> [Coefficients; 2] {
    BUTTERWORTH.map(|q| Coefficients::high_pass(rate, HIGH_PASS_HZ, q))
}

pub fn split_low(rate: f64, hz: f64) -> Coefficients {
    Coefficients::low_pass(rate, hz, FRAC_1_SQRT_2)
}

pub fn split_high(rate: f64, hz: f64) -> Coefficients {
    Coefficients::high_pass(rate, hz, FRAC_1_SQRT_2)
}

pub fn split_phase(rate: f64, hz: f64) -> Coefficients {
    Coefficients::all_pass(rate, hz, FRAC_1_SQRT_2)
}

#[inline]
fn fused(a: f64, b: f64, c: f64) -> f64 {
    if cfg!(target_arch = "aarch64") {
        a.mul_add(b, c)
    } else {
        a * b + c
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    s1: f64,
    s2: f64,
}

impl Memory {
    #[cfg(test)]
    pub fn poison(&mut self) {
        self.s2 = f64::NAN;
    }

    #[inline]
    pub fn run(&mut self, c: &Coefficients, x: f64) -> f64 {
        let y = fused(c.b0, x, self.s1);
        self.s1 = fused(-c.a1, y, fused(c.b1, x, self.s2));
        self.s2 = fused(-c.a2, y, c.b2 * x);
        y
    }

    pub fn run_block(&mut self, coefficients: &Coefficients, block: &mut [f64]) {
        let (c, mut memory) = (*coefficients, *self);
        for x in block {
            *x = memory.run(&c, *x);
        }
        *self = memory;
    }

    pub fn settle(&mut self) {
        for state in [&mut self.s1, &mut self.s2] {
            if state.abs() < QUIET {
                *state = 0.0;
            }
        }
    }

    pub fn sound(&self) -> bool {
        self.s1.is_finite() && self.s2.is_finite()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Cascade<const N: usize> {
    sections: [(Coefficients, Memory); N],
}

impl<const N: usize> Cascade<N> {
    pub fn new(sections: [Coefficients; N]) -> Self {
        Self {
            sections: sections.map(|section| (section, Memory::default())),
        }
    }

    #[inline]
    pub fn run(&mut self, x: f64) -> f64 {
        self.sections
            .iter_mut()
            .fold(x, |x, (section, memory)| memory.run(section, x))
    }

    pub fn run_block(&mut self, block: &mut [f64]) {
        let mut cascade = *self;
        for x in block {
            *x = cascade.run(*x);
        }
        *self = cascade;
    }

    pub fn clear(&mut self) {
        for (_, memory) in &mut self.sections {
            *memory = Memory::default();
        }
    }

    pub fn settle(&mut self) {
        for (_, memory) in &mut self.sections {
            memory.settle();
        }
    }

    pub fn sound(&self) -> bool {
        self.sections.iter().all(|(_, memory)| memory.sound())
    }

    #[cfg(test)]
    pub fn poison(&mut self) {
        self.sections[N - 1].1.s2 = f64::NAN;
    }
}
