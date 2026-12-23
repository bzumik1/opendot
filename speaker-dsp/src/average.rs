use std::time::Duration;

const SECONDS: f64 = 1.0;
const QUIET: f64 = 1e-30;

#[derive(Clone, Copy, Debug)]
pub struct Average {
    limit: f64,
    pace: f64,
    square: f64,
}

impl Average {
    pub fn new(rate: f64, threshold: f64) -> Self {
        Self {
            limit: threshold * threshold,
            pace: 1.0 - (-1.0 / (rate * SECONDS)).exp(),
            square: 0.0,
        }
    }

    pub fn rest(&mut self, pause: Duration) {
        self.square *= (-pause.as_secs_f64() / SECONDS).exp();
    }

    pub fn unplayed(&mut self, dropped: Duration) {
        self.square = (self.square * (dropped.as_secs_f64() / SECONDS).exp()).min(1.0);
    }

    #[inline]
    pub fn run(&mut self, x: f64) -> f64 {
        self.square += (x * x - self.square) * self.pace;
        if self.square > self.limit {
            x * (self.limit / self.square).sqrt()
        } else {
            x
        }
    }

    pub fn settle(&mut self) {
        if self.square < QUIET {
            self.square = 0.0;
        }
    }

    pub fn sound(&self) -> bool {
        self.square.is_finite()
    }

    #[cfg(test)]
    pub fn poison(&mut self) {
        self.square = f64::NAN;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_sound_never_raises_the_average_above_full_scale() {
        let mut average = Average::new(96_000.0, 0.1);
        for _ in 0..9_600 {
            average.run(0.5);
        }
        for seconds in [1, 709, 710, 100_000] {
            average.unplayed(Duration::from_secs(seconds));
            assert!((0.0..=1.0).contains(&average.square), "{seconds}");
            assert!(average.sound());
        }
        assert_eq!(average.square, 1.0);
    }
}
