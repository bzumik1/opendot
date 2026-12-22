use std::time::{Duration, Instant};

pub const MAX_GAP: Duration = Duration::from_secs(60);
pub const THROTTLE_HOLD: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub enter: i32,
    pub leave: i32,
    pub enter_after: Duration,
    pub leave_after: Duration,
    pub max_gap: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            enter: 60_000,
            leave: 55_000,
            enter_after: Duration::from_secs(300),
            leave_after: Duration::from_secs(600),
            max_gap: MAX_GAP,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Cool,
    Between,
    Hot,
}

#[derive(Clone, Copy, Debug)]
struct Track {
    level: Level,
    since: Instant,
    last: Instant,
}

#[derive(Debug, Default)]
pub struct Classifier {
    limits: Limits,
    track: Option<Track>,
    soaked: Option<bool>,
}

impl Classifier {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    pub fn update(&mut self, now: Instant, millidegrees: Option<i32>) -> Option<bool> {
        let limits = self.limits;
        let gap = |track: &Track| now.saturating_duration_since(track.last) > limits.max_gap;
        if self.track.as_ref().is_some_and(gap) {
            self.track = None;
            self.soaked = None;
        }
        let Some(temperature) = millidegrees else {
            return self.soaked;
        };
        let before = self.track.map_or(Level::Between, |track| track.level);
        let level = if temperature >= limits.enter {
            Level::Hot
        } else if temperature < limits.leave {
            Level::Cool
        } else {
            before
        };
        let since = match self.track {
            Some(track) if track.level == level => track.since,
            _ => now,
        };
        self.track = Some(Track {
            level,
            since,
            last: now,
        });
        let held = now.saturating_duration_since(since);
        match level {
            Level::Hot if held >= limits.enter_after => self.soaked = Some(true),
            Level::Cool if self.soaked.is_none() => self.soaked = Some(false),
            Level::Cool | Level::Between if held >= limits.leave_after => {
                self.soaked = Some(false);
            }
            _ => {}
        }
        self.soaked
    }
}

#[derive(Debug, Default)]
pub struct Held(Option<Instant>);

impl Held {
    pub fn update(&mut self, now: Instant, on: Option<bool>, hold: Duration) -> Option<bool> {
        if on == Some(true) {
            self.0 = Some(now);
        }
        let held = |seen| now.saturating_duration_since(seen) < hold;
        if self.0.is_some_and(held) {
            Some(true)
        } else {
            on
        }
    }
}
