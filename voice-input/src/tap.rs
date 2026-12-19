use crate::Clock;
use micprobe::{
    decimate::VOICE_TAPS,
    frame::{UL9_RATE, VOICE_RATE},
    mute::Policy,
};
use std::{
    collections::VecDeque,
    mem,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

pub const CAPACITY: usize = VOICE_RATE as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    Samples,
    Pending,
    End,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rearm {
    SessionEnded,
    Stalled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pushed {
    Open,
    Rearm,
    Overflow,
}

#[derive(Clone, Copy)]
struct Current {
    id: u64,
    started_ns: u64,
    skip: Option<usize>,
}

#[derive(Default)]
struct Ring {
    open: bool,
    fresh_ns: u64,
    next_id: u64,
    current: Option<Current>,
    queue: VecDeque<i16>,
    rearm: Option<Rearm>,
    dropped: u64,
}

impl Ring {
    fn close(&mut self) {
        self.open = false;
        self.current = None;
        self.discard();
    }

    fn discard(&mut self) {
        self.dropped += self.queue.len() as u64;
        self.queue.iter_mut().for_each(|sample| *sample = 0);
        self.queue.clear();
    }

    fn stalled(&mut self, now_ns: u64, stall_ns: u64) -> bool {
        if now_ns.saturating_sub(self.fresh_ns) < stall_ns {
            return false;
        }
        self.close();
        self.rearm = Some(Rearm::Stalled);
        true
    }
}

pub(crate) struct Shared {
    clock: Clock,
    skipped_samples: usize,
    stall_ns: u64,
    ring: Mutex<Ring>,
}

fn skipped_samples(policy: &Policy) -> usize {
    let frames = policy.retention() + VOICE_TAPS - 1;
    frames.div_ceil((UL9_RATE / VOICE_RATE) as usize)
}

fn stall_ns(policy: &Policy) -> u64 {
    policy.max_reading_age as u64 * 1_000_000_000 / u64::from(UL9_RATE)
}

impl Shared {
    pub(crate) fn new(policy: &Policy, clock: Clock) -> Arc<Shared> {
        let ring = Ring {
            queue: VecDeque::with_capacity(CAPACITY),
            ..Ring::default()
        };
        Arc::new(Shared {
            clock,
            skipped_samples: skipped_samples(policy),
            stall_ns: stall_ns(policy),
            ring: Mutex::new(ring),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn close(&self) {
        self.lock().close();
    }

    pub(crate) fn take_rearm(&self) -> Option<Rearm> {
        self.lock().rearm.take()
    }

    pub(crate) fn push(&self, samples: &[f32], captured_ns: u64, now_ns: u64) -> Pushed {
        let mut ring = self.lock();
        if ring.rearm.is_some() {
            return Pushed::Rearm;
        }
        ring.open = true;
        ring.fresh_ns = now_ns;
        let Some(mut current) = ring.current else {
            return Pushed::Open;
        };
        let Some(skip) = current.skip else {
            if captured_ns > current.started_ns {
                current.skip = Some(self.skipped_samples);
                ring.current = Some(current);
            }
            return Pushed::Open;
        };
        let skipped = skip.min(samples.len());
        current.skip = Some(skip - skipped);
        ring.current = Some(current);
        let samples = &samples[skipped..];
        if ring.queue.len() + samples.len() > CAPACITY {
            ring.close();
            return Pushed::Overflow;
        }
        ring.queue.extend(samples.iter().map(|&x| pcm(x)));
        Pushed::Open
    }
}

fn pcm(x: f32) -> i16 {
    (f64::from(x) * 32_768.0).round() as i16
}

#[derive(Clone)]
pub struct Tap(pub(crate) Arc<Shared>);

impl Tap {
    pub fn start(&self, samples: usize) -> Option<Session> {
        let now_ns = (self.0.clock)();
        let mut ring = self.0.lock();
        if !ring.open || ring.current.is_some() || ring.stalled(now_ns, self.0.stall_ns) {
            return None;
        }
        ring.next_id += 1;
        let id = ring.next_id;
        ring.current = Some(Current {
            id,
            started_ns: now_ns,
            skip: None,
        });
        Some(Session {
            shared: Arc::clone(&self.0),
            id,
            left: samples,
        })
    }

    pub fn dropped(&self) -> u64 {
        self.0.lock().dropped
    }
}

pub struct Session {
    shared: Arc<Shared>,
    id: u64,
    left: usize,
}

impl Session {
    pub fn restart(&mut self) {
        let now_ns = (self.shared.clock)();
        let mut ring = self.shared.lock();
        let Some(current) = ring.current.filter(|c| c.id == self.id) else {
            return;
        };
        ring.discard();
        ring.current = Some(Current {
            started_ns: now_ns,
            skip: None,
            ..current
        });
    }

    pub fn read(&mut self, out: &mut [i16]) -> Read {
        let now_ns = (self.shared.clock)();
        let mut ring = self.shared.lock();
        if ring.current.is_none_or(|c| c.id != self.id)
            || ring.stalled(now_ns, self.shared.stall_ns)
        {
            return Read::Lost;
        }
        if self.left < out.len() {
            return Read::End;
        }
        if ring.queue.len() < out.len() {
            return Read::Pending;
        }
        for (out, queued) in out.iter_mut().zip(&mut ring.queue) {
            *out = mem::take(queued);
        }
        ring.queue.drain(..out.len());
        self.left -= out.len();
        Read::Samples
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut ring = self.shared.lock();
        if ring.current.is_some_and(|c| c.id == self.id) {
            ring.close();
            ring.rearm = Some(Rearm::SessionEnded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_skip_and_the_stall_limit_follow_the_policy() {
        for (latency_ms, age, skip, stall) in [
            (0, 9600, 1640, 100_000_000),
            (110, 9600, 3401, 100_000_000),
            (250, 9600, 5642, 100_000_000),
            (250, 4800, 4842, 50_000_000),
        ] {
            let policy = Policy {
                max_reading_age: age,
                ..Policy::synthetic_with_latency(UL9_RATE, latency_ms)
            };
            assert_eq!(skipped_samples(&policy), skip);
            assert_eq!(stall_ns(&policy), stall);
        }
    }

    #[test]
    fn pcm_saturates() {
        assert_eq!(
            [1.5, 1.0, 0.5, 0.0, -1.0, -1.5, f32::NAN].map(pcm),
            [i16::MAX, i16::MAX, 16_384, 0, i16::MIN, i16::MIN, 0]
        );
    }
}
