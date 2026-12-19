use std::{
    mem,
    time::{Duration, Instant},
};

pub const STABLE: Duration = Duration::from_secs(5);
pub const WINDOW: Duration = Duration::from_secs(10 * 60);
pub const QUIET: Duration = Duration::from_secs(10 * 60);
pub const FAULTS: usize = 3;
pub const GAP: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
struct Calm {
    since: Instant,
    last: Instant,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct History {
    pub held: bool,
    pub faults: Vec<Duration>,
}

#[derive(Debug, Default)]
pub struct Health {
    verified: bool,
    failing: bool,
    held: bool,
    problem: Option<bool>,
    faults: Vec<Instant>,
    calm: Option<Calm>,
}

impl Health {
    pub fn restore(history: &History, now: Instant) -> Self {
        let faults: Vec<_> = history
            .faults
            .iter()
            .filter(|age| **age < WINDOW)
            .map(|age| now.checked_sub(*age).unwrap_or(now))
            .collect();
        let held = history.held || faults.len() >= FAULTS;
        Self {
            held,
            faults,
            problem: held.then_some(true),
            ..Self::default()
        }
    }

    pub fn history(&self, now: Instant) -> History {
        History {
            held: self.held,
            faults: self
                .faults
                .iter()
                .map(|at| now.saturating_duration_since(*at))
                .filter(|age| *age < WINDOW)
                .collect(),
        }
    }

    pub fn hold(&mut self) {
        self.verified = false;
        self.held = true;
        self.problem = Some(true);
        self.calm = None;
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn blocked(&self) -> bool {
        self.failing || self.held
    }

    pub fn held(&self) -> bool {
        self.held
    }

    pub fn problem(&self) -> Option<bool> {
        self.problem
    }

    pub fn passed(&mut self, now: Instant) -> bool {
        self.failing = false;
        if self.verified {
            return false;
        }
        let since = match self.calm {
            Some(calm) if now.saturating_duration_since(calm.last) <= GAP => calm.since,
            _ => now,
        };
        self.calm = Some(Calm { since, last: now });
        let needed = if self.held { QUIET } else { STABLE };
        if now.saturating_duration_since(since) < needed {
            return false;
        }
        self.verified = true;
        self.held = false;
        self.problem = Some(false);
        self.calm = None;
        true
    }

    pub fn failed(&mut self, now: Instant) -> bool {
        self.verified = false;
        self.problem = Some(true);
        self.calm = None;
        if mem::replace(&mut self.failing, true) {
            return false;
        }
        self.faults
            .retain(|at| now.saturating_duration_since(*at) < WINDOW);
        self.faults.push(now);
        self.faults
            .drain(..self.faults.len().saturating_sub(FAULTS));
        self.held |= self.faults.len() >= FAULTS;
        true
    }

    pub fn unwatched(&mut self) {
        self.calm = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECK: Duration = Duration::from_millis(200);

    fn until_verified(health: &mut Health, start: Instant, limit: Duration) -> Option<Duration> {
        let mut now = start;
        while now <= start + limit {
            if health.passed(now) {
                return Some(now - start);
            }
            assert!(!health.verified());
            now += CHECK;
        }
        None
    }

    fn repaired(health: &mut Health, at: Instant) {
        assert!(health.failed(at));
        assert_eq!(until_verified(health, at, STABLE * 2), Some(STABLE));
    }

    #[test]
    fn nothing_is_known_at_first_and_five_stable_seconds_verify_it() {
        let mut health = Health::default();
        assert!(!health.verified() && !health.blocked());
        assert_eq!(health.problem(), None);
        let start = Instant::now();
        assert!(!health.passed(start));
        assert_eq!(health.problem(), None);
        assert_eq!(until_verified(&mut health, start, STABLE), Some(STABLE));
        assert!(health.verified());
        assert_eq!(health.problem(), Some(false));
        assert!(!health.passed(start + STABLE + CHECK));
    }

    #[test]
    fn a_failed_check_starts_the_five_seconds_again() {
        let mut health = Health::default();
        let start = Instant::now();
        assert_eq!(until_verified(&mut health, start, STABLE - CHECK * 2), None);
        let fault = start + STABLE - CHECK;
        assert!(health.failed(fault) && health.blocked());
        assert_eq!(health.problem(), Some(true));
        assert!(!health.failed(fault + CHECK));
        let again = fault + CHECK * 2;
        assert!(!health.passed(again) && !health.blocked());
        assert_eq!(health.problem(), Some(true));
        assert_eq!(until_verified(&mut health, again, STABLE), Some(STABLE));
    }

    #[test]
    fn unwatched_time_is_not_stable() {
        let start = Instant::now();
        let mut health = Health::default();
        assert!(!health.passed(start));
        assert!(!health.passed(start + STABLE));
        assert!(!health.passed(start + STABLE + GAP));
        let mut health = Health::default();
        assert_eq!(until_verified(&mut health, start, STABLE - CHECK), None);
        health.unwatched();
        assert_eq!(
            until_verified(&mut health, start + STABLE, STABLE),
            Some(STABLE)
        );
        health.unwatched();
        assert!(health.verified());
    }

    #[test]
    fn the_third_fault_within_ten_minutes_needs_ten_quiet_minutes() {
        let mut health = Health::default();
        let start = Instant::now();
        repaired(&mut health, start);
        repaired(&mut health, start + WINDOW / 2);
        let third = start + WINDOW - CHECK;
        assert!(health.failed(third) && health.held());
        let calm = third + CHECK;
        assert_eq!(until_verified(&mut health, calm, QUIET / 2), None);
        assert!(health.blocked());
        let fourth = calm + QUIET / 2 + CHECK;
        assert!(health.failed(fourth));
        assert_eq!(until_verified(&mut health, fourth, QUIET), Some(QUIET));
        assert!(!health.held() && !health.blocked());
        repaired(&mut health, fourth + QUIET + CHECK);
    }

    #[test]
    fn three_faults_in_a_longer_time_do_not() {
        let mut health = Health::default();
        let start = Instant::now();
        for fault in 0..6 {
            repaired(&mut health, start + WINDOW / 2 * fault);
        }
    }

    #[test]
    fn a_restart_keeps_the_faults_and_the_hold_but_nothing_verified() {
        let start = Instant::now();
        let mut health = Health::default();
        repaired(&mut health, start);
        let restart = start + STABLE + CHECK;
        let mut health = Health::restore(&health.history(restart), restart);
        assert!(!health.verified() && !health.held());
        assert_eq!(health.problem(), None);
        assert_eq!(until_verified(&mut health, restart, STABLE), Some(STABLE));
        repaired(&mut health, start + WINDOW / 2);
        let third = start + WINDOW - CHECK;
        assert!(health.failed(third) && health.held());
        for restart in 1..3 {
            let restart = third + QUIET / 2 * restart;
            let history = health.history(restart);
            health = Health::restore(&history, restart);
            assert!(health.blocked() && !health.verified());
            assert_eq!(until_verified(&mut health, restart, QUIET - CHECK), None);
        }
        let long = third + QUIET * 100;
        health = Health::restore(&health.history(long), long);
        assert!(health.history(long).faults.is_empty() && health.held());
        assert_eq!(until_verified(&mut health, long, QUIET), Some(QUIET));
        assert_eq!(health.history(long + QUIET), History::default());
    }

    #[test]
    fn faults_before_a_restart_count_for_ten_minutes_only() {
        let start = Instant::now();
        let mut health = Health::default();
        repaired(&mut health, start);
        repaired(&mut health, start + WINDOW / 2);
        for (third, held) in [(WINDOW - CHECK, true), (WINDOW, false)] {
            let third = start + third;
            let mut health = Health::restore(&health.history(third), third);
            assert!(health.failed(third));
            assert_eq!(health.held(), held);
        }
    }

    #[test]
    fn a_hold_takes_back_the_verification() {
        let start = Instant::now();
        let mut health = Health::default();
        assert_eq!(until_verified(&mut health, start, STABLE), Some(STABLE));
        health.hold();
        assert!(!health.verified() && health.blocked());
        let again = start + STABLE + CHECK;
        assert_eq!(until_verified(&mut health, again, QUIET), Some(QUIET));
    }

    #[test]
    fn one_long_fault_counts_once() {
        let mut health = Health::default();
        let start = Instant::now();
        assert!(health.failed(start));
        for check in 1..100 {
            assert!(!health.failed(start + CHECK * check));
        }
        assert!(!health.held());
    }

    #[test]
    fn a_ring_that_comes_and_goes_is_held() {
        let mut health = Health::default();
        let start = Instant::now();
        for fault in 0..3 {
            assert!(!health.held());
            assert!(health.failed(start + CHECK * 2 * fault));
            assert!(!health.passed(start + CHECK * (2 * fault + 1)));
        }
        assert!(health.held() && health.blocked());
    }
}
