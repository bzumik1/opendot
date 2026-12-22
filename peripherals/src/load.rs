use crate::{
    files::{self, Files},
    ring::{self, MODULES},
};
use std::time::{Duration, Instant};

const SOUND: &str = "asound";
const FULL_SCALE: f64 = 255.0 * 255.0 * 3.0 * MODULES as f64;

pub const BRIGHT: f64 = 0.1;
pub const MAX_GAP: Duration = Duration::from_secs(30);

fn numbered(name: &str, prefix: &str, suffix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|n| n.strip_suffix(suffix))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub fn worse(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (None, _) | (_, None) => None,
        _ => Some(false),
    }
}

fn substream(status: &str) -> Option<bool> {
    let first = status.lines().next()?;
    if first == "closed" {
        return Some(false);
    }
    match first.strip_prefix("state:")?.trim() {
        "RUNNING" | "DRAINING" => Some(true),
        "SETUP" | "PREPARED" => Some(false),
        _ => None,
    }
}

pub fn playback(proc: &dyn Files) -> Option<bool> {
    let mut state = None;
    let children = |path: &str, prefix, suffix| -> Option<Vec<String>> {
        let names = proc.list(path).ok()?.into_iter();
        Some(names.filter(|n| numbered(n, prefix, suffix)).collect())
    };
    let mut add = |found| {
        state = Some(match state {
            None => found,
            Some(before) => worse(before, found),
        });
    };
    for card in children(SOUND, "card", "")? {
        let card = format!("{SOUND}/{card}");
        let Some(devices) = children(&card, "pcm", "p") else {
            add(None);
            continue;
        };
        for device in devices {
            let device = format!("{card}/{device}");
            let Some(substreams) = children(&device, "sub", "") else {
                add(None);
                continue;
            };
            for sub in substreams {
                let status = files::text(proc, &format!("{device}/{sub}/status"));
                add(status.ok().and_then(|s| substream(&s)));
            }
        }
    }
    state.flatten()
}

pub fn ring_output(sys: &dyn Files) -> Option<f64> {
    let ring = ring::discover(sys).ok()?;
    let sum: f64 = ring
        .modules
        .iter()
        .map(|m| {
            let intensity: u32 = m.state.intensity.iter().sum();
            f64::from(m.state.brightness) * f64::from(intensity)
        })
        .sum();
    Some(sum / FULL_SCALE)
}

#[derive(Default)]
pub struct History {
    looked: Option<Instant>,
    bright: bool,
    window: Option<Option<bool>>,
    taken: bool,
}

impl History {
    pub fn look(&mut self, now: Instant, playing: Option<bool>, ring: Option<f64>) {
        let gap = self
            .looked
            .replace(now)
            .is_none_or(|before| now.saturating_duration_since(before) > MAX_GAP);
        let bright = ring.is_some_and(|output| output >= BRIGHT);
        let lit = ring.map(|_| bright && self.bright && !gap);
        self.bright = bright;
        let mut found = worse(playing, lit);
        if gap {
            found = worse(found, None);
        }
        self.window = Some(match self.window {
            None => found,
            Some(before) => worse(before, found),
        });
    }

    pub fn take(&mut self) -> Option<bool> {
        let window = self.window.take().flatten();
        if self.taken {
            window
        } else {
            self.taken = true;
            None
        }
    }
}
