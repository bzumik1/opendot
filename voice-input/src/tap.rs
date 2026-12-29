use super::Clock;
use micprobe::{
    decimate::VOICE_TAPS,
    frame::{UL9_RATE, VOICE_RATE},
    mute::Policy,
};
use std::{
    collections::VecDeque,
    ptr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{Ordering, compiler_fence},
    },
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
pub enum Capture {
    Waiting,
    Running,
    Over,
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
    Stale,
    Overflow,
}

#[derive(Clone, Copy)]
struct Current {
    id: u64,
    started_ns: u64,
    skip: Option<usize>,
    restarted: bool,
}

#[derive(Default)]
struct Ring {
    open: bool,
    reading_ns: u64,
    next_id: u64,
    current: Option<Current>,
    queue: VecDeque<i16>,
    rearm: Option<Rearm>,
    dropped: u64,
}

fn wipe(slot: &mut i16) {
    unsafe { ptr::write_volatile(slot, 0) };
}

fn fresh(reading_ns: u64, now_ns: u64, limit_ns: u64) -> bool {
    now_ns
        .checked_sub(reading_ns)
        .is_some_and(|age| age < limit_ns)
}

impl Ring {
    fn close(&mut self) {
        self.open = false;
        self.current = None;
        self.discard();
    }

    fn discard(&mut self) {
        self.dropped += self.queue.len() as u64;
        self.queue.iter_mut().for_each(wipe);
        compiler_fence(Ordering::SeqCst);
        self.queue.clear();
    }

    fn stalled(&mut self, now_ns: u64, stall_ns: u64) -> bool {
        if fresh(self.reading_ns, now_ns, stall_ns) {
            return false;
        }
        self.close();
        self.rearm = Some(Rearm::Stalled);
        true
    }
}

pub(crate) struct Shared {
    clock: Clock,
    skip: Skip,
    retained_samples: usize,
    stall_ns: u64,
    ring: Mutex<Ring>,
}

const FACTOR: usize = (UL9_RATE / VOICE_RATE) as usize;

#[derive(Clone, Copy)]
struct Skip {
    frames: usize,
    clock_error: usize,
    slowest_rate_millionths: u128,
}

impl Skip {
    fn new(policy: &Policy) -> Skip {
        let slowest = 1_000_000 - policy.max_rate_error_ppm.min(1_000_000);
        Skip {
            frames: policy.retention() + VOICE_TAPS - 1,
            clock_error: policy.max_sync_error,
            slowest_rate_millionths: u128::from(UL9_RATE) * u128::from(slowest),
        }
    }

    fn delay_samples(self) -> usize {
        self.frames.div_ceil(FACTOR)
    }

    fn samples(self, since_start_ns: u64) -> usize {
        let since_start =
            u128::from(since_start_ns) * self.slowest_rate_millionths / 1_000_000_000_000_000;
        (self.frames + self.clock_error + 1)
            .saturating_sub(usize::try_from(since_start).unwrap_or(usize::MAX))
            .div_ceil(FACTOR)
    }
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
            skip: Skip::new(policy),
            retained_samples: policy.retention() / FACTOR,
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

    pub(crate) fn finish_release(&self) -> bool {
        let mut ring = self.lock();
        ring.rearm != Some(Rearm::Stalled) && !ring.stalled((self.clock)(), self.stall_ns)
    }

    pub(crate) fn push(&self, samples: &[f32], captured_ns: u64, reading_ns: u64) -> Pushed {
        let mut ring = self.lock();
        let now_ns = (self.clock)();
        if let Some(reason) = ring.rearm {
            return match reason {
                Rearm::SessionEnded => Pushed::Rearm,
                Rearm::Stalled => Pushed::Stale,
            };
        }
        if !fresh(reading_ns, now_ns, self.stall_ns)
            || (ring.open && !fresh(ring.reading_ns, now_ns, self.stall_ns))
        {
            ring.close();
            return Pushed::Stale;
        }
        ring.open = true;
        ring.reading_ns = reading_ns;
        let Some(mut current) = ring.current else {
            return Pushed::Open;
        };
        let Some(skip) = current.skip else {
            if captured_ns > current.started_ns {
                current.skip = Some(self.skip.samples(captured_ns - current.started_ns));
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

pub fn pcm(x: f32) -> i16 {
    (f64::from(x) * 32_768.0).round() as i16
}

#[derive(Clone)]
pub struct Tap(pub(crate) Arc<Shared>);

impl Tap {
    pub fn start(&self, samples: usize) -> Option<Session> {
        let mut ring = self.0.lock();
        let now_ns = (self.0.clock)();
        if !ring.open || ring.current.is_some() || ring.stalled(now_ns, self.0.stall_ns) {
            return None;
        }
        ring.next_id += 1;
        let id = ring.next_id;
        ring.current = Some(Current {
            id,
            started_ns: now_ns,
            skip: None,
            restarted: false,
        });
        Some(Session {
            shared: Arc::clone(&self.0),
            id,
            left: samples,
        })
    }

    pub fn fresh(&self) -> bool {
        self.0.finish_release()
    }

    pub fn skipped_samples(&self) -> usize {
        self.0.skip.delay_samples()
    }

    pub fn skipped_samples_since(&self, since_start_ns: u64) -> usize {
        self.0.skip.samples(since_start_ns)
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
        let mut ring = self.shared.lock();
        let now_ns = (self.shared.clock)();
        let Some(current) = ring.current.filter(|c| c.id == self.id) else {
            return;
        };
        if ring.stalled(now_ns, self.shared.stall_ns) {
            return;
        }
        ring.discard();
        ring.current = Some(Current {
            started_ns: now_ns,
            skip: None,
            restarted: true,
            ..current
        });
    }

    fn current(&self) -> Option<(MutexGuard<'_, Ring>, Current)> {
        let mut ring = self.shared.lock();
        let now_ns = (self.shared.clock)();
        let current = ring.current.filter(|c| c.id == self.id)?;
        (!ring.stalled(now_ns, self.shared.stall_ns)).then_some((ring, current))
    }

    pub fn capture(&self) -> Capture {
        let Some((ring, current)) = self.current() else {
            return Capture::Lost;
        };
        let Some(skip) = current.skip else {
            return if current.restarted {
                Capture::Running
            } else {
                Capture::Waiting
            };
        };
        if skip.saturating_add(self.left) > ring.queue.len() + self.shared.retained_samples {
            Capture::Running
        } else {
            Capture::Over
        }
    }

    pub fn read(&mut self, out: &mut [i16]) -> Read {
        let Some((mut ring, _)) = self.current() else {
            return Read::Lost;
        };
        if self.left < out.len() {
            return Read::End;
        }
        if ring.queue.len() < out.len() {
            return Read::Pending;
        }
        for (out, queued) in out.iter_mut().zip(&mut ring.queue) {
            *out = *queued;
            wipe(queued);
        }
        compiler_fence(Ordering::SeqCst);
        ring.queue.drain(..out.len());
        drop(ring);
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
            assert_eq!(Skip::new(&policy).delay_samples(), skip);
            assert_eq!(stall_ns(&policy), stall);
        }
    }

    #[test]
    fn the_rest_of_the_block_after_the_start_is_kept() {
        let skip = Skip::new(&Policy::synthetic(UL9_RATE));
        assert_eq!(skip.clock_error, 480);
        for (block, error) in (1..=1500).zip((0..=480).cycle()) {
            for ppm in [-500, 0, 500] {
                let rate = 96_000.0 * (1.0 + f64::from(ppm) / 1e6);
                let since_start_ns = (f64::from(block + error) / rate * 1e9) as u64;
                let kept = skip.samples(since_start_ns) * FACTOR + block as usize;
                let lost = kept - skip.frames;
                assert!(
                    (480 - error as usize..490).contains(&lost),
                    "{block} {error}"
                );
            }
        }
        assert_eq!(skip.samples(1_000_000_000), 0);
        assert_eq!(skip.samples(u64::MAX), 0);
    }

    #[test]
    fn even_the_first_release_needs_a_current_switch_reading() {
        let policy = Policy {
            max_reading_age: 4800,
            ..Policy::synthetic(UL9_RATE)
        };
        let now = 1_000_000_000;
        for (reading, expected) in [
            (now + 1, Pushed::Stale),
            (now, Pushed::Open),
            (now - 49_999_999, Pushed::Open),
            (now - 50_000_000, Pushed::Stale),
        ] {
            let shared = Shared::new(&policy, Arc::new(move || now));
            assert_eq!(shared.push(&[], now, reading), expected);
            assert_eq!(Tap(shared).start(1).is_some(), expected == Pushed::Open);
        }
    }

    #[test]
    fn a_clock_behind_the_switch_reading_revokes_an_active_session() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let now = Arc::new(AtomicU64::new(1_000_000_000));
        let clock = Arc::clone(&now);
        let shared = Shared::new(
            &Policy::synthetic(UL9_RATE),
            Arc::new(move || clock.load(Ordering::SeqCst)),
        );
        let tap = Tap(Arc::clone(&shared));
        let at = now.load(Ordering::SeqCst);
        assert_eq!(shared.push(&[], at, at), Pushed::Open);
        let mut session = tap.start(1).unwrap();
        now.store(at - 1, Ordering::SeqCst);
        assert_eq!(session.read(&mut [0]), Read::Lost);
        now.store(at, Ordering::SeqCst);
        assert!(tap.start(1).is_none());
        assert_eq!(session.capture(), Capture::Lost);
    }

    #[test]
    fn restart_cannot_bridge_an_expired_switch_reading() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let now = Arc::new(AtomicU64::new(1_000_000_000));
        let clock = Arc::clone(&now);
        let shared = Shared::new(
            &Policy::synthetic(UL9_RATE),
            Arc::new(move || clock.load(Ordering::SeqCst)),
        );
        let tap = Tap(Arc::clone(&shared));
        let at = now.load(Ordering::SeqCst);
        assert_eq!(shared.push(&[], at, at), Pushed::Open);
        let mut session = tap.start(1).unwrap();
        now.store(at + shared.stall_ns, Ordering::SeqCst);
        session.restart();
        assert_eq!(shared.lock().rearm, Some(Rearm::Stalled));
        assert_eq!(
            shared.push(&[], at + shared.stall_ns, at + shared.stall_ns),
            Pushed::Stale
        );
        assert_eq!(session.capture(), Capture::Lost);
        assert!(tap.start(1).is_none());
    }

    const QUEUED: usize = 64;

    fn queued() -> (Arc<Shared>, Session) {
        let now = 1_000_000_000;
        let shared = Shared::new(&Policy::synthetic(UL9_RATE), Arc::new(move || now));
        assert_eq!(shared.push(&[], now, now), Pushed::Open);
        let session = Tap(Arc::clone(&shared)).start(QUEUED).unwrap();
        assert_eq!(shared.push(&[], u64::MAX, now), Pushed::Open);
        assert_eq!(shared.push(&[0.5; QUEUED], now, now), Pushed::Open);
        assert_eq!(shared.lock().queue, [16_384; QUEUED]);
        (shared, session)
    }

    fn slots(shared: &Shared) -> Vec<i16> {
        let queue = std::mem::take(&mut shared.lock().queue);
        assert!(queue.is_empty());
        let mut slots = Vec::from(queue);
        assert!(slots.capacity() >= QUEUED);
        unsafe { slots.set_len(QUEUED) };
        slots
    }

    #[test]
    fn clearing_the_queue_alone_keeps_the_samples() {
        let (shared, _session) = queued();
        shared.lock().queue.clear();
        assert_eq!(slots(&shared), [16_384; QUEUED]);
    }

    #[test]
    fn read_samples_are_wiped_in_the_queue() {
        let (shared, mut session) = queued();
        let mut out = [0; QUEUED];
        assert_eq!(session.read(&mut out), Read::Samples);
        assert_eq!(out, [16_384; QUEUED]);
        assert_eq!(slots(&shared), [0; QUEUED]);
    }

    #[test]
    fn discarded_samples_are_wiped_in_the_queue() {
        let (shared, mut session) = queued();
        session.restart();
        assert_eq!(slots(&shared), [0; QUEUED]);

        let (shared, session) = queued();
        drop(session);
        assert_eq!(slots(&shared), [0; QUEUED]);

        let (shared, _session) = queued();
        shared.close();
        assert_eq!(slots(&shared), [0; QUEUED]);
    }

    #[test]
    fn pcm_saturates() {
        assert_eq!(
            [1.5, 1.0, 0.5, 0.0, -1.0, -1.5, f32::NAN].map(pcm),
            [i16::MAX, i16::MAX, 16_384, 0, i16::MIN, i16::MIN, 0]
        );
    }
}
