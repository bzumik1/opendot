use std::{
    ops::RangeInclusive,
    time::{Duration, Instant},
};

pub const STALE_AFTER: Duration = Duration::from_secs(60);
pub const HOTTEST_DB: f64 = -12.0;
const STEPS: [(f64, f64); 3] = [(50.0, -3.0), (60.0, -6.0), (70.0, HOTTEST_DB)];
const BELIEVED: RangeInclusive<f64> = -40.0..=125.0;
const HYSTERESIS: f64 = 3.0;

#[derive(Default)]
pub struct Heat {
    reading: Option<(Instant, usize)>,
}

fn step(celsius: f64) -> usize {
    STEPS.iter().filter(|(from, _)| celsius >= *from).count()
}

impl Heat {
    fn step(&self, now: Instant) -> usize {
        match self.reading {
            Some((at, step)) if now.saturating_duration_since(at) <= STALE_AFTER => step,
            _ => STEPS.len(),
        }
    }

    pub fn read(&mut self, celsius: Option<f64>, now: Instant) {
        let current = self.step(now);
        self.reading = celsius
            .filter(|celsius| BELIEVED.contains(celsius))
            .map(|celsius| {
                let held = step(celsius + HYSTERESIS).min(current);
                (now, step(celsius).max(held))
            });
    }

    pub fn decibels(&self, now: Instant) -> f64 {
        match self.step(now).checked_sub(1) {
            None => 0.0,
            Some(index) => STEPS.get(index).map_or(HOTTEST_DB, |(_, db)| *db),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_strange_and_old_readings_are_the_hottest_step() {
        let start = Instant::now();
        let mut heat = Heat::default();
        assert_eq!(heat.decibels(start), HOTTEST_DB);
        for celsius in [
            None,
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(f64::NEG_INFINITY),
            Some(-41.0),
            Some(126.0),
        ] {
            heat.read(Some(20.0), start);
            assert_eq!(heat.decibels(start), 0.0);
            heat.read(celsius, start);
            assert_eq!(heat.decibels(start), HOTTEST_DB);
        }
        heat.read(Some(20.0), start);
        assert_eq!(heat.decibels(start + STALE_AFTER), 0.0);
        let late = start + STALE_AFTER + Duration::from_millis(1);
        assert_eq!(heat.decibels(late), HOTTEST_DB);
    }

    #[test]
    fn steps_rise_at_once_and_fall_with_hysteresis() {
        let now = Instant::now();
        let mut heat = Heat::default();
        for (celsius, db) in [
            (49.9, -3.0),
            (46.9, 0.0),
            (49.9, 0.0),
            (50.0, -3.0),
            (47.1, -3.0),
            (46.9, 0.0),
            (70.0, -12.0),
            (67.5, -12.0),
            (66.0, -6.0),
            (20.0, 0.0),
        ] {
            heat.read(Some(celsius), now);
            assert_eq!(heat.decibels(now), db, "{celsius}");
        }
    }

    #[test]
    fn a_failed_reading_does_not_forget_the_hysteresis() {
        let now = Instant::now();
        for failed in [None, Some(f64::NAN), Some(126.0)] {
            let mut heat = Heat::default();
            for (celsius, db) in [(Some(71.0), -12.0), (failed, -12.0), (Some(69.0), -12.0)] {
                heat.read(celsius, now);
                assert_eq!(heat.decibels(now), db, "{celsius:?}");
            }
        }
    }

    #[test]
    fn a_stale_reading_does_not_forget_the_hysteresis() {
        let start = Instant::now();
        let late = start + STALE_AFTER + Duration::from_secs(1);
        let mut heat = Heat::default();
        heat.read(Some(25.0), start);
        assert_eq!(heat.decibels(late), HOTTEST_DB);
        heat.read(Some(69.0), late);
        assert_eq!(heat.decibels(late), HOTTEST_DB);
        heat.read(Some(66.9), late);
        assert_eq!(heat.decibels(late), -6.0);
    }
}
