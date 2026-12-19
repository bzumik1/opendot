#![allow(dead_code)]

use micprobe::frame::Capture;
use micprobe::mute::{Event, Gate, MuteReading};
use micprobe::timeline::{Anchor, TimedReading};

pub const ROUNDING: usize = 1;
pub const AGE_DRIFT: usize = 5;

pub fn sine(rate: u32, hz: f64, rms_dbfs: f64, frames: usize) -> Vec<f64> {
    let a = 10f64.powf(rms_dbfs / 20.0) * 2f64.sqrt();
    (0..frames)
        .map(|i| a * (2.0 * std::f64::consts::PI * hz * i as f64 / f64::from(rate)).sin())
        .collect()
}

pub fn chunks(cap: &Capture, size: usize) -> Vec<Vec<Vec<i32>>> {
    let mut out = Vec::new();
    let mut f = 0;
    while f < cap.frames() {
        let end = (f + size).min(cap.frames());
        out.push(cap.slice(f, end).channels);
        f = end;
    }
    out
}

pub fn open_at(events: &[Event], frame: u64) -> bool {
    events
        .iter()
        .rev()
        .find_map(|e| match *e {
            Event::Opened { frame: f } if f < frame => Some(true),
            Event::Closed { frame: f, .. } if f < frame => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

pub fn at(frame: usize, reading: MuteReading) -> TimedReading {
    at_rate(frame, reading, 96_000)
}

pub fn at_rate(frame: usize, reading: MuteReading, rate: u32) -> TimedReading {
    TimedReading {
        reading,
        taken_ns: Anchor::nominal(frame as u64, rate).mono_ns,
    }
}

pub fn anchor_after(frame: u64, block: usize) -> Anchor {
    Anchor::nominal((frame + block as u64).next_multiple_of(960), 96_000)
}

pub fn step(g: &mut Gate, reading: Option<MuteReading>, block: &mut [Vec<i32>]) {
    g.anchor(anchor_after(g.frames(), block[0].len()));
    if let Some(r) = reading {
        g.observe(at(g.frames() as usize, r));
    }
    g.process(block);
}
