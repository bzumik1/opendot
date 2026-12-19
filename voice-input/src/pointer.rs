use crate::Captured;

const NANOS_PER_3_FRAMES: i128 = 31_250;
const TOLERANCE_NS: u64 = 5_000_000;
const TOLERANCE_THIRDS: u128 = 3 * TOLERANCE_NS as u128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Observation {
    pub trigger_ns: u64,
    pub status_ns: u64,
    pub queried_ns: u64,
    pub avail: u64,
    pub avail_max: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timing {
    pub end: Captured,
    pub residual_ns: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    ZeroTimestamp,
    TriggerChanged,
    ClockOrder,
    ClockBackwards,
    StaleStatus,
    ShortAvail,
    AvailBeyondBuffer,
    AvailMaxBeyondBuffer,
    Overflow,
    PointerBackwards,
    RepeatMismatch,
    Step,
    Residual,
}

#[derive(Clone, Copy, Debug)]
struct Last {
    trigger_ns: u64,
    status_ns: u64,
    queried_ns: u64,
    pointer: u64,
}

#[derive(Debug)]
pub struct Tracker {
    period: u64,
    buffer: u64,
    consumed: u64,
    last: Option<Last>,
    failed: Option<Error>,
}

impl Tracker {
    pub fn new(period: u64, buffer: u64) -> Option<Self> {
        (period > 0 && buffer >= period).then_some(Self {
            period,
            buffer,
            consumed: 0,
            last: None,
            failed: None,
        })
    }

    pub fn observe(&mut self, o: Observation) -> Result<i64, Error> {
        self.observe_period(o).map(|timing| timing.residual_ns)
    }

    pub fn observe_period(&mut self, o: Observation) -> Result<Timing, Error> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let result = self.check(o);
        if let Err(error) = result {
            self.failed = Some(error);
        }
        result
    }

    fn check(&mut self, o: Observation) -> Result<Timing, Error> {
        if o.trigger_ns == 0 || o.status_ns == 0 || o.queried_ns == 0 {
            return Err(Error::ZeroTimestamp);
        }
        if self.last.is_some_and(|l| l.trigger_ns != o.trigger_ns) {
            return Err(Error::TriggerChanged);
        }
        if o.status_ns < o.trigger_ns || o.queried_ns < o.status_ns {
            return Err(Error::ClockOrder);
        }
        if self
            .last
            .is_some_and(|l| o.status_ns < l.status_ns || o.queried_ns < l.queried_ns)
        {
            return Err(Error::ClockBackwards);
        }
        if o.queried_ns - o.status_ns > TOLERANCE_NS {
            return Err(Error::StaleStatus);
        }
        if o.avail < self.period {
            return Err(Error::ShortAvail);
        }
        if o.avail > self.buffer {
            return Err(Error::AvailBeyondBuffer);
        }
        if o.avail_max > self.buffer {
            return Err(Error::AvailMaxBeyondBuffer);
        }
        let pointer = self.consumed.checked_add(o.avail).ok_or(Error::Overflow)?;
        if let Some(l) = self.last {
            if pointer < l.pointer {
                return Err(Error::PointerBackwards);
            }
            if (o.status_ns == l.status_ns) != (pointer == l.pointer) {
                return Err(Error::RepeatMismatch);
            }
            let step = thirds(o.status_ns - l.status_ns, pointer - l.pointer);
            if step.unsigned_abs() > TOLERANCE_THIRDS {
                return Err(Error::Step);
            }
        }
        let residual = thirds(o.status_ns - o.trigger_ns, pointer);
        if residual.unsigned_abs() > TOLERANCE_THIRDS {
            return Err(Error::Residual);
        }
        let nanos = i64::try_from(residual / 3).map_err(|_| Error::Overflow)?;
        let end = thirds(o.status_ns - o.trigger_ns, o.avail - self.period);
        if end <= 0 {
            return Err(Error::ClockOrder);
        }
        let mono_ns = o.trigger_ns + (end / 3) as u64;
        let rounding = end % 3;
        let uncertainty = (residual - rounding).abs().max(rounding);
        let uncertainty_ns = ((uncertainty + 2) / 3) as u64;
        self.consumed = self
            .consumed
            .checked_add(self.period)
            .ok_or(Error::Overflow)?;
        self.last = Some(Last {
            trigger_ns: o.trigger_ns,
            status_ns: o.status_ns,
            queried_ns: o.queried_ns,
            pointer,
        });
        Ok(Timing {
            end: Captured {
                mono_ns,
                uncertainty_ns,
            },
            residual_ns: nanos,
        })
    }
}

fn thirds(elapsed_ns: u64, frames: u64) -> i128 {
    3 * i128::from(elapsed_ns) - NANOS_PER_3_FRAMES * i128::from(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRIGGER: u64 = 7_000_000_000;
    const PERIOD: u64 = 960;
    const BUFFER: u64 = 7_680;
    const PERIOD_NS: u64 = 10_000_000;
    const LIMIT: u64 = 5_000_000;

    fn tracker() -> Tracker {
        Tracker::new(PERIOD, BUFFER).unwrap()
    }

    fn at(elapsed_ns: u64, avail: u64) -> Observation {
        Observation {
            trigger_ns: TRIGGER,
            status_ns: TRIGGER + elapsed_ns,
            queried_ns: TRIGGER + elapsed_ns,
            avail,
            avail_max: avail,
        }
    }

    fn rejects(mut t: Tracker, o: Observation, error: Error) {
        assert_eq!(t.observe(o), Err(error));
        assert_eq!(t.observe(at(2 * PERIOD_NS, PERIOD)), Err(error));
    }

    fn started() -> Tracker {
        let mut t = tracker();
        assert_eq!(t.observe(at(PERIOD_NS, PERIOD)), Ok(0));
        t
    }

    #[test]
    fn draining_a_single_status_dates_each_period_separately() {
        let mut t = tracker();
        for n in 1..=4 {
            let mut o = at(4 * PERIOD_NS + 700, (5 - n) * PERIOD);
            o.queried_ns += n * 1000;
            let timing = t.observe_period(o).unwrap();
            assert_eq!(timing.end.mono_ns, TRIGGER + n * PERIOD_NS + 700);
            assert_eq!(timing.end.uncertainty_ns, 700);
            assert_eq!(timing.residual_ns, 700);
        }
    }

    #[test]
    fn fractional_frames_cover_both_estimates_without_rounding_up_the_end() {
        for period in 960..963 {
            for tail in 0..3 {
                for shift in [-4999999_i64, -1, 0, 1, 4999999] {
                    let elapsed = ((period + tail) * 31250 / 3) as u64;
                    let o = at(
                        elapsed.checked_add_signed(shift).unwrap(),
                        (period + tail) as u64,
                    );
                    let end = Tracker::new(period as u64, BUFFER)
                        .unwrap()
                        .observe_period(o)
                        .unwrap()
                        .end;
                    let center = 3 * i128::from(end.mono_ns);
                    let status = 3 * i128::from(o.status_ns) - tail * 31250;
                    let nominal = 3 * i128::from(TRIGGER) + period * 31250;
                    assert!((0..3).contains(&(status - center)));
                    let radius = (nominal - center).abs().max(status - center);
                    assert_eq!(end.uncertainty_ns, ((radius + 2) / 3) as u64);
                }
            }
        }
    }

    #[test]
    fn impossible_end_is_permanent_across_both_interfaces() {
        let mut t = Tracker::new(1, BUFFER).unwrap();
        assert_eq!(t.observe_period(at(10_416, 2)), Err(Error::ClockOrder));
        rejects(t, at(20_833, 2), Error::ClockOrder);
    }

    #[test]
    fn geometry_needs_a_period_that_fits_the_buffer() {
        assert!(Tracker::new(0, 0).is_none());
        assert!(Tracker::new(0, BUFFER).is_none());
        assert!(Tracker::new(PERIOD, PERIOD - 1).is_none());
        assert!(Tracker::new(PERIOD, PERIOD).is_some());
        assert!(Tracker::new(u64::MAX, u64::MAX).is_some());
    }

    #[test]
    fn steady_periods_stay_at_zero_for_an_hour() {
        let mut t = tracker();
        for n in 1..=360_000 {
            assert_eq!(t.observe(at(n * PERIOD_NS, PERIOD)), Ok(0));
        }
    }

    #[test]
    fn residual_is_positive_when_the_pointer_lags_and_truncates_to_zero() {
        assert_eq!(tracker().observe(at(PERIOD_NS + 7, PERIOD)), Ok(7));
        assert_eq!(tracker().observe(at(PERIOD_NS - 7, PERIOD)), Ok(-7));
        assert_eq!(tracker().observe(at(PERIOD_NS, PERIOD + 1)), Ok(-10_416));
        assert_eq!(tracker().observe(at(PERIOD_NS, PERIOD + 2)), Ok(-20_833));
    }

    #[test]
    fn backlog_drains_on_a_repeated_status() {
        let mut t = tracker();
        let mut o = at(3 * PERIOD_NS, 3 * PERIOD);
        assert_eq!(t.observe(o), Ok(0));
        o.avail = 2 * PERIOD;
        o.avail_max = 0;
        o.queried_ns += 1_000;
        assert_eq!(t.observe(o), Ok(0));
        o.avail = PERIOD;
        assert_eq!(t.observe(o), Ok(0));
        assert_eq!(t.observe(at(4 * PERIOD_NS, PERIOD)), Ok(0));
    }

    #[test]
    fn repeated_status_and_pointer_go_together() {
        rejects(started(), at(PERIOD_NS, PERIOD), Error::RepeatMismatch);
        let mut t = tracker();
        t.observe(at(2 * PERIOD_NS, 2 * PERIOD)).unwrap();
        rejects(t, at(2 * PERIOD_NS + 1, PERIOD), Error::RepeatMismatch);
    }

    #[test]
    fn zero_timestamps_are_rejected() {
        let good = at(PERIOD_NS, PERIOD);
        for o in [
            Observation {
                trigger_ns: 0,
                ..good
            },
            Observation {
                status_ns: 0,
                ..good
            },
            Observation {
                queried_ns: 0,
                ..good
            },
        ] {
            rejects(tracker(), o, Error::ZeroTimestamp);
        }
    }

    #[test]
    fn trigger_must_stay() {
        let good = at(2 * PERIOD_NS, PERIOD);
        for trigger_ns in [TRIGGER - 1, TRIGGER + 1] {
            let o = Observation { trigger_ns, ..good };
            rejects(started(), o, Error::TriggerChanged);
        }
    }

    #[test]
    fn clocks_keep_their_order() {
        let mut o = at(PERIOD_NS, PERIOD);
        o.queried_ns = o.status_ns - 1;
        rejects(tracker(), o, Error::ClockOrder);
        o = at(PERIOD_NS, PERIOD);
        o.status_ns = TRIGGER - 1;
        rejects(tracker(), o, Error::ClockOrder);
        rejects(started(), at(PERIOD_NS - 1, PERIOD), Error::ClockBackwards);
        let mut t = tracker();
        o = at(2 * PERIOD_NS, 2 * PERIOD);
        o.queried_ns += 2;
        t.observe(o).unwrap();
        o.queried_ns -= 1;
        o.avail = PERIOD;
        rejects(t, o, Error::ClockBackwards);
    }

    #[test]
    fn status_age_is_bounded() {
        let mut o = at(PERIOD_NS, PERIOD);
        o.queried_ns = o.status_ns + LIMIT;
        assert_eq!(tracker().observe(o), Ok(0));
        o.queried_ns += 1;
        rejects(tracker(), o, Error::StaleStatus);
    }

    #[test]
    fn avail_stays_between_period_and_buffer() {
        rejects(tracker(), at(PERIOD_NS, PERIOD - 1), Error::ShortAvail);
        let full = at(8 * PERIOD_NS, BUFFER);
        assert_eq!(tracker().observe(full), Ok(0));
        let over = Observation {
            avail: BUFFER + 1,
            ..full
        };
        rejects(tracker(), over, Error::AvailBeyondBuffer);
        let peak = Observation {
            avail_max: BUFFER + 1,
            ..full
        };
        rejects(tracker(), peak, Error::AvailMaxBeyondBuffer);
    }

    #[test]
    fn pointer_never_goes_back() {
        let mut t = tracker();
        t.observe(at(3 * PERIOD_NS, 3 * PERIOD)).unwrap();
        let o = at(3 * PERIOD_NS + 1, 2 * PERIOD - 1);
        rejects(t, o, Error::PointerBackwards);
    }

    #[test]
    fn residual_limit_is_inclusive_on_both_sides() {
        for elapsed in [PERIOD_NS - LIMIT, PERIOD_NS + LIMIT] {
            assert!(tracker().observe(at(elapsed, PERIOD)).is_ok());
        }
        for elapsed in [PERIOD_NS - LIMIT - 1, PERIOD_NS + LIMIT + 1] {
            rejects(tracker(), at(elapsed, PERIOD), Error::Residual);
        }
    }

    #[test]
    fn residual_limit_counts_thirds_of_a_nanosecond() {
        let pointer = PERIOD + 1;
        let floor = pointer * 31_250 / 3;
        assert_eq!(
            tracker().observe(at(floor + LIMIT, pointer)),
            Ok(LIMIT as i64 - 1)
        );
        rejects(tracker(), at(floor + LIMIT + 1, pointer), Error::Residual);
    }

    #[test]
    fn step_limit_is_inclusive_and_separate_from_the_residual() {
        let early = PERIOD_NS - 3_000_000;
        let mut t = tracker();
        assert_eq!(t.observe(at(early, PERIOD)), Ok(-3_000_000));
        assert_eq!(
            t.observe(at(early + PERIOD_NS + LIMIT, PERIOD)),
            Ok(2_000_000)
        );
        t = tracker();
        t.observe(at(early, PERIOD)).unwrap();
        rejects(t, at(early + PERIOD_NS + LIMIT + 1, PERIOD), Error::Step);
        let late = PERIOD_NS + 3_000_000;
        t = tracker();
        t.observe(at(late, PERIOD)).unwrap();
        rejects(t, at(late + PERIOD_NS - LIMIT - 1, PERIOD), Error::Step);
    }

    #[test]
    fn slow_drift_ends_at_the_residual_limit() {
        let mut t = tracker();
        for n in 1..=5 {
            let drift = n * 1_000_000;
            assert_eq!(
                t.observe(at(n * PERIOD_NS + drift, PERIOD)),
                Ok(drift as i64)
            );
        }
        rejects(t, at(6 * PERIOD_NS + 6_000_000, PERIOD), Error::Residual);
    }

    #[test]
    fn extreme_values_fail_without_a_panic() {
        let mut t = Tracker::new(PERIOD, u64::MAX).unwrap();
        t.observe(at(PERIOD_NS, PERIOD)).unwrap();
        rejects(t, at(2 * PERIOD_NS, u64::MAX), Error::Overflow);
        let t = Tracker::new(PERIOD, u64::MAX).unwrap();
        rejects(t, at(PERIOD_NS, u64::MAX), Error::Residual);
        let o = Observation {
            trigger_ns: 1,
            status_ns: u64::MAX,
            queried_ns: u64::MAX,
            avail: PERIOD,
            avail_max: 0,
        };
        rejects(tracker(), o, Error::Residual);
    }
}
