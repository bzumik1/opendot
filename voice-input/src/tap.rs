use super::Clock;
use micprobe::{
    decimate::VOICE_TAPS,
    frame::{UL9_RATE, VOICE_RATE},
    mute::Policy,
};
use std::{
    collections::VecDeque,
    hint::black_box,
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
    allowance: usize,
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
    history: History,
}

#[derive(Default)]
struct History {
    slots: Box<[i16]>,
    next: usize,
    kept: usize,
    released: u64,
    last: usize,
    end: Option<u64>,
}

impl History {
    fn wipe(&mut self) {
        if self.kept > 0 {
            erase(&mut self.slots);
        }
        self.next = 0;
        self.kept = 0;
        self.end = None;
    }

    fn release(&mut self, samples: usize) {
        self.last = samples;
        self.released += samples as u64;
    }

    fn remember(&mut self, samples: &[f32]) {
        let begins = self.released - self.last.min(samples.len()) as u64;
        if self.end != Some(begins) {
            self.wipe();
        }
        if samples.len() > self.last {
            self.wipe();
            return;
        }
        let limit = self.slots.len();
        for &sample in &samples[samples.len().saturating_sub(limit)..] {
            self.slots[self.next] = pcm(sample);
            self.next = (self.next + 1) % limit;
            self.kept = (self.kept + 1).min(limit);
        }
        self.end = Some(self.released);
    }

    fn samples(&self) -> impl Iterator<Item = &i16> {
        let (later, earlier) = self.slots.split_at(self.next);
        let unused = self.slots.len() - self.kept;
        earlier.iter().chain(later).skip(unused)
    }

    fn is_current(&self) -> bool {
        self.end == Some(self.released)
    }
}

fn erase(samples: &mut [i16]) {
    samples.fill(0);
    black_box(samples);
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
        self.history.wipe();
    }

    fn discard(&mut self) {
        self.dropped += self.queue.len() as u64;
        let (front, back) = self.queue.as_mut_slices();
        erase(front);
        erase(back);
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
        ring.history.release(samples.len());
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
        if ring.queue.len() + samples.len() > CAPACITY + current.allowance {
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
        let (ring, now_ns) = self.idle()?;
        Some(self.begin(ring, samples, now_ns, None))
    }

    pub fn start_with_history(&self, samples: usize, after: usize) -> Option<(Session, usize)> {
        let (mut ring, now_ns) = self.idle()?;
        if !ring.history.is_current() {
            return None;
        }
        let before = ring.history.kept.checked_sub(after)?;
        if before == 0 {
            return None;
        }
        let Ring { queue, history, .. } = &mut *ring;
        queue.extend(history.samples());
        history.wipe();
        Some((self.begin(ring, samples, now_ns, Some(0)), before))
    }

    pub fn keep_history(&self, limit: usize) {
        let mut ring = self.0.lock();
        ring.close();
        ring.history.slots = vec![0; limit].into();
        ring.queue.reserve_exact(CAPACITY + limit);
    }

    pub fn remember(&self, samples: &[f32]) -> usize {
        let mut ring = self.0.lock();
        let now_ns = (self.0.clock)();
        if ring.history.slots.is_empty() || !ring.open || ring.stalled(now_ns, self.0.stall_ns) {
            return 0;
        }
        ring.history.remember(samples);
        ring.history.kept
    }

    pub fn forget(&self) {
        self.0.lock().history.wipe();
    }

    fn idle(&self) -> Option<(MutexGuard<'_, Ring>, u64)> {
        let mut ring = self.0.lock();
        let now_ns = (self.0.clock)();
        let idle = ring.open && ring.current.is_none() && !ring.stalled(now_ns, self.0.stall_ns);
        idle.then_some((ring, now_ns))
    }

    fn begin(
        &self,
        mut ring: MutexGuard<'_, Ring>,
        samples: usize,
        started_ns: u64,
        skip: Option<usize>,
    ) -> Session {
        ring.next_id += 1;
        let id = ring.next_id;
        let allowance = ring.queue.len();
        ring.current = Some(Current {
            id,
            started_ns,
            skip,
            restarted: false,
            allowance,
        });
        Session {
            shared: Arc::clone(&self.0),
            id,
            left: samples,
        }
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
            allowance: 0,
            ..current
        });
    }

    fn current(&self) -> Option<(MutexGuard<'_, Ring>, Current)> {
        let mut ring = self.shared.lock();
        let now_ns = (self.shared.clock)();
        let current = ring.current.filter(|c| c.id == self.id)?;
        (!ring.stalled(now_ns, self.shared.stall_ns)).then_some((ring, current))
    }

    pub fn queued(&self) -> usize {
        self.current().map_or(0, |(ring, _)| ring.queue.len())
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
            *out = mem::take(queued);
        }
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

    struct Bench {
        now: Arc<std::sync::atomic::AtomicU64>,
        shared: Arc<Shared>,
        tap: Tap,
        next: u16,
    }

    impl Bench {
        fn new(limit: usize) -> Bench {
            use std::sync::atomic::{AtomicU64, Ordering};
            let now = Arc::new(AtomicU64::new(1_000_000_000));
            let clock = Arc::clone(&now);
            let shared = Shared::new(
                &Policy::synthetic(UL9_RATE),
                Arc::new(move || clock.load(Ordering::SeqCst)),
            );
            let tap = Tap(Arc::clone(&shared));
            tap.keep_history(limit);
            Bench {
                now,
                shared,
                tap,
                next: 0,
            }
        }

        fn wait(&self, ns: u64) -> u64 {
            self.now.fetch_add(ns, std::sync::atomic::Ordering::SeqCst) + ns
        }

        fn push(&mut self, samples: usize) -> (Pushed, Vec<f32>) {
            let now = self.wait(1_000_000);
            let block: Vec<f32> = (0..samples)
                .map(|_| {
                    self.next = self.next.wrapping_add(1);
                    f32::from(self.next as i16) / 32_768.0
                })
                .collect();
            (self.shared.push(&block, now, now), block)
        }

        fn hear(&mut self, samples: usize) -> Vec<i16> {
            let (pushed, block) = self.push(samples);
            assert_eq!(pushed, Pushed::Open);
            self.tap.remember(&block);
            block.into_iter().map(pcm).collect()
        }

        fn kept(&self) -> Vec<i16> {
            self.shared.lock().history.samples().copied().collect()
        }

        fn slots(&self) -> Vec<i16> {
            self.shared.lock().history.slots.to_vec()
        }
    }

    #[test]
    fn a_history_that_ends_leaves_no_sample_in_its_storage() {
        type End = fn(&mut Bench);
        let ends: [(&str, End); 6] = [
            ("forgotten", |bench| bench.tap.forget()),
            ("closed", |bench| bench.shared.close()),
            ("stalled", |bench| {
                bench.wait(bench.shared.stall_ns);
                assert!(bench.tap.start(1).is_none());
            }),
            ("late", |bench| {
                bench.wait(bench.shared.stall_ns);
                let now = bench.wait(0);
                assert_eq!(bench.shared.push(&[0.5], now, now), Pushed::Stale);
            }),
            ("handed over", |bench| {
                drop(bench.tap.start_with_history(1, 0).unwrap());
            }),
            ("taken from another block", |bench| {
                bench.tap.remember(&[0.5; 300]);
            }),
        ];
        for (name, end) in ends {
            for heard in [100, 1000, 1700] {
                let mut bench = Bench::new(1000);
                bench.hear(heard - 50);
                bench.hear(50);
                let used = bench.slots().iter().filter(|sample| **sample != 0).count();
                assert_eq!(used, heard.min(1000), "{name}");
                end(&mut bench);
                assert_eq!(bench.slots(), [0; 1000], "{name} {heard}");
                assert!(bench.kept().is_empty(), "{name}");
            }
        }
    }

    #[test]
    fn a_plain_session_gets_no_more_room_because_a_history_is_kept() {
        for restarted in [false, true] {
            let mut bench = Bench::new(1000);
            bench.hear(1000);
            let mut session = if restarted {
                let (mut session, _) = bench.tap.start_with_history(CAPACITY * 2, 0).unwrap();
                session.restart();
                session
            } else {
                bench.tap.start(CAPACITY * 2).unwrap()
            };
            bench.wait(1_000_000);
            bench.push(1);
            assert_eq!(session.read(&mut [0]), Read::Pending);
            while bench.shared.lock().current.unwrap().skip != Some(0) {
                bench.push(1);
            }
            let queued = session.queued();
            assert_eq!(bench.push(CAPACITY - queued).0, Pushed::Open);
            assert_eq!(session.queued(), CAPACITY);
            assert_eq!(bench.push(1).0, Pushed::Overflow, "{restarted}");
        }
    }

    #[test]
    fn without_a_limit_no_history_is_kept() {
        let mut bench = Bench::new(0);
        bench.hear(160);
        assert!(bench.kept().is_empty());
        assert!(bench.tap.start_with_history(1, 0).is_none());
        let session = bench.tap.start(CAPACITY * 2).unwrap();
        assert_eq!(session.queued(), 0);
        assert_eq!(bench.shared.lock().queue.capacity(), {
            let queue: VecDeque<i16> = VecDeque::with_capacity(CAPACITY);
            queue.capacity()
        });
    }

    #[test]
    fn a_history_with_a_hole_starts_anew() {
        let mut bench = Bench::new(1000);
        bench.hear(300);
        let latest = bench.hear(200);
        assert_eq!(bench.kept().len(), 500);
        bench.push(100);
        assert!(bench.tap.start_with_history(1, 0).is_none());
        assert_eq!(bench.kept().len(), 500);
        let fresh = bench.hear(50);
        assert_eq!(bench.kept(), fresh);
        assert_ne!(latest, fresh);
        let (_, block) = bench.push(80);
        bench.tap.remember(&block[30..]);
        assert_eq!(bench.kept().len(), 50);
        bench.tap.remember(&block);
        assert_eq!(bench.kept().len(), 80);
        bench.tap.remember(&[0.0; 81]);
        assert!(bench.kept().is_empty());
        bench.hear(10);
        bench.tap.forget();
        assert!(bench.kept().is_empty());
        assert!(bench.tap.start_with_history(1, 0).is_none());
    }

    #[test]
    fn a_late_reading_or_a_session_erases_the_history() {
        let mut bench = Bench::new(1000);
        bench.hear(300);
        bench.wait(bench.shared.stall_ns);
        assert!(bench.tap.start_with_history(1, 0).is_none());
        assert!(bench.kept().is_empty());
        assert_eq!(bench.shared.take_rearm(), Some(Rearm::Stalled));
        bench.hear(300);
        bench.wait(bench.shared.stall_ns);
        bench.tap.remember(&[0.5]);
        assert!(bench.kept().is_empty());
        bench.shared.take_rearm();
        bench.hear(300);
        assert!(bench.tap.start_with_history(1, 300).is_none());
        assert!(bench.tap.start_with_history(1, 301).is_none());
        let (session, before) = bench.tap.start_with_history(1, 299).unwrap();
        assert_eq!(before, 1);
        assert!(bench.kept().is_empty());
        let (_, block) = bench.push(10);
        bench.tap.remember(&block);
        drop(session);
        assert!(bench.kept().is_empty());
        assert_eq!(bench.shared.take_rearm(), Some(Rearm::SessionEnded));
    }

    #[test]
    fn a_queue_with_history_holds_a_full_second_of_live_samples_as_well() {
        let mut bench = Bench::new(1000);
        bench.hear(1000);
        let (session, _) = bench.tap.start_with_history(CAPACITY * 2, 0).unwrap();
        let storage = bench.shared.lock().queue.capacity();
        assert!(storage >= CAPACITY + 1000);
        assert_eq!(bench.push(CAPACITY).0, Pushed::Open);
        assert_eq!(bench.shared.lock().queue.capacity(), storage);
        assert_eq!(bench.push(1).0, Pushed::Overflow);
        assert_eq!(session.capture(), Capture::Lost);
    }

    #[test]
    fn any_order_of_events_keeps_the_history_equal_to_the_latest_unbroken_stretch() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        let mut sessions = 0;
        for limit in [1, 160, 777, 4000] {
            let mut bench = Bench::new(limit);
            let mut expected: Vec<i16> = Vec::new();
            let mut current = false;
            for _ in 0..20_000 {
                match random(40) {
                    0 => {
                        bench.shared.close();
                        (expected, current) = (Vec::new(), false);
                    }
                    1 => {
                        bench.tap.forget();
                        (expected, current) = (Vec::new(), false);
                    }
                    2 => {
                        bench.push(1 + random(200) as usize);
                        current = false;
                    }
                    3 => {
                        bench.wait(bench.shared.stall_ns);
                        assert!(bench.tap.start(1).is_none());
                        bench.shared.take_rearm();
                        (expected, current) = (Vec::new(), false);
                    }
                    4 => {
                        let (_, block) = bench.push(2 + random(300) as usize);
                        let from = 1 + random(block.len() as u64 - 1) as usize;
                        bench.tap.remember(&block[from..]);
                        expected = block[from..].iter().map(|&x| pcm(x)).collect();
                        current = true;
                    }
                    5 => {
                        let after = random(limit as u64 + 2) as usize;
                        let started = bench.tap.start_with_history(usize::MAX, after);
                        assert_eq!(started.is_some(), current && after < expected.len());
                        if let Some((mut session, before)) = started {
                            sessions += 1;
                            assert_eq!(before, expected.len() - after);
                            let (_, block) = bench.push(1 + random(300) as usize);
                            expected.extend(block.iter().map(|&x| pcm(x)));
                            let mut out = vec![0; expected.len()];
                            assert_eq!(session.read(&mut out), Read::Samples);
                            assert_eq!(out, expected);
                            assert_eq!(session.read(&mut [0]), Read::Pending);
                            drop(session);
                            bench.shared.take_rearm();
                            (expected, current) = (Vec::new(), false);
                        }
                    }
                    _ => {
                        let heard = bench.hear(1 + random(300) as usize);
                        if !current {
                            expected.clear();
                        }
                        expected.extend(heard);
                        current = true;
                    }
                }
                expected.drain(..expected.len().saturating_sub(limit));
                assert_eq!(bench.kept(), expected);
                assert_eq!(bench.shared.lock().history.is_current(), current);
                let used = bench.slots().iter().filter(|sample| **sample != 0).count();
                assert!(used <= expected.len());
            }
        }
        assert!(sessions > 500, "{sessions}");
    }

    #[test]
    fn pcm_saturates() {
        assert_eq!(
            [1.5, 1.0, 0.5, 0.0, -1.0, -1.5, f32::NAN].map(pcm),
            [i16::MAX, i16::MAX, 16_384, 0, i16::MIN, i16::MIN, 0]
        );
    }
}
