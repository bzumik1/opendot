use crate::proto::{Fields, FrameError, Value};
use std::{
    io::{self, Write},
    os::unix::net::UnixStream,
    sync::{
        Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const REQUEST: u32 = 36;
pub const RESPONSE: u32 = 37;
pub const PATIENCE: Duration = Duration::from_secs(5);

const EARLIEST: u64 = 1_796_083_200;
const SLICE: Duration = Duration::from_millis(50);
#[cfg(feature = "announce-https")]
const KEPT_LIMIT: Duration = Duration::from_secs(24 * 3600);

#[derive(Debug, Clone, Copy)]
pub struct Sample {
    epoch: u64,
    taken: Instant,
}

impl Sample {
    pub fn now(&self) -> Duration {
        Duration::from_secs(self.epoch) + self.taken.elapsed()
    }

    #[cfg(feature = "announce-https")]
    pub fn usable_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.taken) < KEPT_LIMIT
    }

    fn parse(payload: &[u8], taken: Instant) -> Option<Self> {
        let epoch = epoch(payload).ok().flatten().map(u64::from)?;
        (epoch >= EARLIEST).then_some(Self { epoch, taken })
    }
}

fn epoch(payload: &[u8]) -> Result<Option<u32>, FrameError> {
    let mut epoch = None;
    for field in Fields::new(payload) {
        if let (1, Value::Fixed32(seconds)) = field? {
            epoch = Some(seconds);
        }
    }
    Ok(epoch)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Cancelled,
    Unanswered,
    Invalid,
}

#[derive(Clone, Copy)]
enum Phase {
    Idle,
    Wanted,
    Sent(Instant),
}

struct State {
    closed: bool,
    phase: Phase,
    round: u64,
    answer: Option<(u64, Option<Sample>)>,
}

struct Answer {
    sample: Option<Sample>,
    closed: bool,
}

pub struct Clock {
    state: Mutex<State>,
    changed: Condvar,
    waker: UnixStream,
    patience: Duration,
}

impl Clock {
    pub fn pair(patience: Duration) -> io::Result<(Self, UnixStream)> {
        let (wake, waker) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        let clock = Self {
            state: Mutex::new(State {
                closed: false,
                phase: Phase::Idle,
                round: 0,
                answer: None,
            }),
            changed: Condvar::new(),
            waker,
            patience,
        };
        Ok((clock, wake))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn expired(&self, sent: Instant) -> bool {
        sent.elapsed() > self.patience
    }

    pub fn sample(&self, cancel: &AtomicBool) -> Result<Sample, Missing> {
        let answer = self.answer(cancel)?;
        if answer.closed {
            return Err(Missing::Unanswered);
        }
        answer.sample.ok_or(Missing::Invalid)
    }

    #[cfg(feature = "announce-https")]
    pub fn last_sample(&self, cancel: &AtomicBool) -> Result<Sample, Missing> {
        self.answer(cancel)?.sample.ok_or(Missing::Invalid)
    }

    fn answer(&self, cancel: &AtomicBool) -> Result<Answer, Missing> {
        let deadline = Instant::now() + self.patience;
        let mut joined = None;
        let mut state = self.lock();
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(Missing::Cancelled);
            }
            let answer = state
                .answer
                .filter(|(round, _)| joined.is_some_and(|joined| *round >= joined))
                .map(|(_, sample)| sample);
            let closed = state.closed;
            if let Some(sample) = answer {
                return Ok(Answer { sample, closed });
            }
            if closed {
                return Err(Missing::Unanswered);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Missing::Unanswered);
            }
            if joined == Some(state.round) && matches!(state.phase, Phase::Idle) {
                joined = None;
            }
            if joined.is_none() {
                match state.phase {
                    Phase::Idle => {
                        state.round += 1;
                        state.phase = Phase::Wanted;
                        joined = Some(state.round);
                        let _ = (&self.waker).write(&[0]);
                    }
                    Phase::Sent(sent) if self.expired(sent) => {}
                    Phase::Wanted | Phase::Sent(_) => joined = Some(state.round),
                }
            }
            state = self
                .changed
                .wait_timeout(state, SLICE.min(deadline - now))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    #[cfg(any(test, feature = "weekly-lab"))]
    pub fn maintenance_sample(
        &self,
        boot_id: [u8; 16],
        uptime: impl FnOnce() -> Option<Duration>,
        cancel: &AtomicBool,
    ) -> Result<bootctl_ubi::maintenance::TimeSample, Missing> {
        let answer = self.answer(cancel)?;
        let sample = answer.sample.ok_or(Missing::Invalid)?;
        if answer.closed {
            return Err(Missing::Unanswered);
        }
        let uptime = uptime().ok_or(Missing::Invalid)?;
        let epoch_seconds = sample
            .now()
            .as_secs()
            .try_into()
            .map_err(|_| Missing::Invalid)?;
        if cancel.load(Ordering::SeqCst) {
            return Err(Missing::Cancelled);
        }
        if self.lock().closed {
            return Err(Missing::Unanswered);
        }
        Ok(bootctl_ubi::maintenance::TimeSample {
            boot_id,
            epoch_seconds,
            uptime,
        })
    }

    #[cfg(any(all(test, opendot_maintenance), feature = "weekly-lab"))]
    fn prepare(
        &self,
        boot_id: [u8; 16],
        uptime: &impl Fn() -> Option<Duration>,
        cancel: &AtomicBool,
    ) -> Result<(bootctl_ubi::maintenance::TimeSample, Duration), Missing> {
        let sample = self.maintenance_sample(boot_id, uptime, cancel)?;
        let now = uptime().ok_or(Missing::Invalid)?;
        if cancel.load(Ordering::SeqCst) {
            return Err(Missing::Cancelled);
        }
        if self.lock().closed {
            return Err(Missing::Unanswered);
        }
        Ok((sample, now))
    }

    #[cfg(any(all(test, opendot_maintenance), feature = "weekly-lab"))]
    pub fn maintain_first<'a, T>(
        clocks: impl IntoIterator<Item = &'a Clock>,
        boot_id: [u8; 16],
        uptime: impl Fn() -> Option<Duration>,
        cancel: &AtomicBool,
        settle: impl FnOnce(bootctl_ubi::maintenance::TimeSample, Duration) -> io::Result<T>,
    ) -> io::Result<T> {
        for clock in clocks {
            match clock.prepare(boot_id, &uptime, cancel) {
                Ok((sample, now)) => return settle(sample, now),
                Err(Missing::Unanswered) => {}
                Err(why) => return Err(io::ErrorKind::from(why).into()),
            }
        }
        Err(io::ErrorKind::NotConnected.into())
    }

    #[cfg(all(test, opendot_maintenance))]
    pub fn maintain(
        &self,
        running: &bootctl::RunningSystem,
        approvals: bootctl_ubi::maintenance::Approvals<'_>,
        dir: &std::path::Path,
        uptime: impl Fn() -> Option<Duration>,
        cancel: &AtomicBool,
    ) -> io::Result<bool> {
        Self::maintain_first([self], *running.boot_id(), uptime, cancel, |sample, now| {
            approvals.poll(dir, sample, now, running)
        })
    }

    pub fn take_request(&self) -> bool {
        let mut state = self.lock();
        let wanted = matches!(state.phase, Phase::Wanted);
        if wanted {
            state.phase = Phase::Sent(Instant::now());
        }
        wanted
    }

    pub fn receive(&self, payload: &[u8]) {
        let taken = Instant::now();
        let mut state = self.lock();
        let Phase::Sent(sent) = state.phase else {
            return;
        };
        state.phase = Phase::Idle;
        if !self.expired(sent) {
            state.answer = Some((state.round, Sample::parse(payload, taken)));
        }
        self.changed.notify_all();
    }

    #[cfg(any(feature = "weekly-lab", feature = "announce-https"))]
    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    pub fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_all();
    }
}

#[cfg(any(all(test, opendot_maintenance), feature = "weekly-lab"))]
impl From<Missing> for io::ErrorKind {
    fn from(why: Missing) -> Self {
        match why {
            Missing::Cancelled => Self::Interrupted,
            Missing::Invalid => Self::InvalidData,
            Missing::Unanswered => Self::NotConnected,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::proto::Message;
    use std::{sync::Arc, thread};

    pub const NOW: u64 = 1_900_000_000;

    pub fn response(epoch: u32) -> Vec<u8> {
        Message::default().fixed32(1, epoch).into_bytes()
    }

    pub fn sample(epoch: u64) -> Sample {
        Sample {
            epoch,
            taken: Instant::now(),
        }
    }

    #[cfg_attr(
        all(feature = "speaker-output", not(feature = "simulated-output")),
        allow(dead_code)
    )]
    pub fn answering(epoch: u64) -> Arc<Clock> {
        answering_in_turn(move |_| Some(epoch))
    }

    #[cfg_attr(
        all(feature = "speaker-output", not(feature = "simulated-output")),
        allow(dead_code)
    )]
    pub fn answering_in_turn(epoch: impl Fn(usize) -> Option<u64> + Send + 'static) -> Arc<Clock> {
        driven(move |clock, asked| {
            if let Some(epoch) = epoch(asked) {
                clock.receive(&response(epoch as u32));
            }
        })
    }

    #[cfg(feature = "announce-https")]
    #[cfg_attr(
        all(feature = "speaker-output", not(feature = "simulated-output")),
        allow(dead_code)
    )]
    pub fn closing_with_answer(last: usize, epoch: u64) -> Arc<Clock> {
        driven(move |clock, asked| {
            if asked < last {
                clock.receive(&response(NOW as u32));
            } else {
                answer_then_close(clock, &response(epoch as u32));
            }
        })
    }

    #[cfg(feature = "announce-https")]
    #[cfg_attr(
        all(feature = "speaker-output", not(feature = "simulated-output")),
        allow(dead_code)
    )]
    pub fn answered_long_ago(age: Duration) -> Arc<Clock> {
        driven(move |clock, _| {
            let sample = Sample {
                epoch: NOW - age.as_secs(),
                taken: Instant::now().checked_sub(age).unwrap(),
            };
            let mut state = clock.lock();
            state.phase = Phase::Idle;
            state.answer = Some((state.round, Some(sample)));
            clock.changed.notify_all();
        })
    }

    #[cfg_attr(
        all(feature = "speaker-output", not(feature = "simulated-output")),
        allow(dead_code)
    )]
    fn driven(answer: impl Fn(&Clock, usize) + Send + 'static) -> Arc<Clock> {
        let clock = Arc::new(Clock::pair(Duration::from_secs(1)).unwrap().0);
        let home = Arc::downgrade(&clock);
        thread::spawn(move || {
            let mut asked = 0;
            while let Some(clock) = home.upgrade() {
                if clock.take_request() {
                    answer(&clock, asked);
                    asked += 1;
                }
                drop(clock);
                thread::sleep(Duration::from_millis(2));
            }
        });
        clock
    }

    fn ask(clock: &Arc<Clock>) -> thread::JoinHandle<Result<Sample, Missing>> {
        let clock = Arc::clone(clock);
        thread::spawn(move || clock.sample(&AtomicBool::new(false)))
    }

    fn wait_request(clock: &Clock) {
        let started = Instant::now();
        while !clock.take_request() {
            assert!(started.elapsed() < Duration::from_secs(2), "no request");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn clock(patience: u64) -> Arc<Clock> {
        Arc::new(Clock::pair(Duration::from_millis(patience)).unwrap().0)
    }

    pub fn answer_then_close(clock: &Clock, payload: &[u8]) {
        let mut state = clock.lock();
        state.phase = Phase::Idle;
        state.answer = Some((state.round, Sample::parse(payload, Instant::now())));
        state.closed = true;
        drop(state);
        clock.changed.notify_all();
    }

    fn wait_joined(clock: &Clock, round: u64) {
        let started = Instant::now();
        while clock.lock().round < round {
            assert!(started.elapsed() < Duration::from_secs(2), "not joined");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn ask_maintenance(
        clock: &Arc<Clock>,
        cancel: &Arc<AtomicBool>,
    ) -> thread::JoinHandle<Result<(), Missing>> {
        let (clock, cancel) = (Arc::clone(clock), Arc::clone(cancel));
        thread::spawn(move || {
            clock
                .maintenance_sample([0; 16], || Some(Duration::from_secs(1)), &cancel)
                .map(|_| ())
        })
    }

    #[cfg(feature = "announce-https")]
    #[test]
    fn a_kept_sample_is_usable_for_a_day_from_its_arrival() {
        let kept = sample(NOW);
        let day = Duration::from_secs(24 * 3600);
        assert!(kept.usable_at(kept.taken));
        assert!(kept.usable_at(kept.taken + day - Duration::from_millis(1)));
        assert!(!kept.usable_at(kept.taken + day));
        assert!(!kept.usable_at(kept.taken + day * 2));
    }

    #[test]
    fn a_sample_runs_on_the_monotonic_clock() {
        let sample = sample(NOW);
        thread::sleep(Duration::from_millis(30));
        let elapsed = sample.now() - Duration::from_secs(NOW);
        assert!(elapsed >= Duration::from_millis(30) && elapsed < Duration::from_secs(5));
    }

    #[test]
    fn only_the_answer_to_a_request_is_a_time() {
        let clock = clock(1000);
        clock.receive(&response(NOW as u32));
        assert!(!clock.take_request());
        let asked = ask(&clock);
        let started = Instant::now();
        while !matches!(clock.lock().phase, Phase::Wanted) {
            assert!(started.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(1));
        }
        clock.receive(&response(NOW as u32 + 900));
        wait_request(&clock);
        clock.receive(&response(NOW as u32 + 5));
        clock.receive(&response(NOW as u32 + 700));
        assert_eq!(asked.join().unwrap().unwrap().epoch, NOW + 5);
        let again = ask(&clock);
        wait_request(&clock);
        clock.receive(&response(NOW as u32 + 60));
        assert_eq!(again.join().unwrap().unwrap().epoch, NOW + 60);
    }

    #[test]
    fn an_implausible_answer_is_refused() {
        let bad = [
            Vec::new(),
            response(0),
            response(7),
            response(EARLIEST as u32 - 1),
            Message::default().uint(1, NOW).into_bytes(),
            Message::default().string(2, "CET-1CEST").into_bytes(),
            vec![0x0d, 1, 2],
        ];
        for payload in bad {
            let clock = clock(1000);
            let asked = ask(&clock);
            wait_request(&clock);
            clock.receive(&payload);
            assert_eq!(asked.join().unwrap().unwrap_err(), Missing::Invalid);
        }
    }

    #[test]
    fn a_late_answer_never_serves_a_later_request() {
        let clock = clock(150);
        let first = ask(&clock);
        wait_request(&clock);
        assert_eq!(first.join().unwrap().unwrap_err(), Missing::Unanswered);
        thread::sleep(Duration::from_millis(60));
        let second = ask(&clock);
        thread::sleep(Duration::from_millis(40));
        assert!(!clock.take_request());
        clock.receive(&response(NOW as u32));
        wait_request(&clock);
        clock.receive(&response(NOW as u32 + 9));
        assert_eq!(second.join().unwrap().unwrap().epoch, NOW + 9);
    }

    #[test]
    fn who_waits_for_an_answer_that_came_too_late_asks_again() {
        let clock = clock(3000);
        let asked = ask(&clock);
        wait_request(&clock);
        let long_ago = Instant::now().checked_sub(Duration::from_secs(10)).unwrap();
        clock.lock().phase = Phase::Sent(long_ago);
        clock.receive(&response(NOW as u32));
        wait_request(&clock);
        clock.receive(&response(NOW as u32 + 9));
        assert_eq!(asked.join().unwrap().unwrap().epoch, NOW + 9);
    }

    #[test]
    fn a_cancelled_or_closed_request_ends_at_once() {
        let clock = clock(3000);
        let cancel = Arc::new(AtomicBool::new(false));
        let (asking, stop) = (Arc::clone(&clock), Arc::clone(&cancel));
        let asked = thread::spawn(move || asking.sample(&stop));
        wait_request(&clock);
        let started = Instant::now();
        cancel.store(true, Ordering::SeqCst);
        assert_eq!(asked.join().unwrap().unwrap_err(), Missing::Cancelled);
        let asked = ask(&clock);
        clock.close();
        assert_eq!(asked.join().unwrap().unwrap_err(), Missing::Unanswered);
        clock.receive(&response(NOW as u32));
        let after = clock.sample(&AtomicBool::new(false));
        assert_eq!(after.unwrap_err(), Missing::Unanswered);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn an_answer_published_with_the_close_is_judged_by_its_reader() {
        let cases = [
            (response(7), Missing::Invalid),
            (response(NOW as u32), Missing::Unanswered),
        ];
        for (payload, maintenance) in cases {
            let public = clock(1000);
            let asked = ask(&public);
            wait_joined(&public, 1);
            answer_then_close(&public, &payload);
            assert_eq!(asked.join().unwrap().unwrap_err(), Missing::Unanswered);

            #[cfg(feature = "announce-https")]
            {
                let returning = clock(1000);
                let asking = Arc::clone(&returning);
                let asked = thread::spawn(move || asking.last_sample(&AtomicBool::new(false)));
                wait_joined(&returning, 1);
                answer_then_close(&returning, &payload);
                let epoch = asked.join().unwrap().map(|sample| sample.epoch);
                let valid = maintenance == Missing::Unanswered;
                assert_eq!(epoch, valid.then_some(NOW).ok_or(Missing::Invalid));
                let after = returning.last_sample(&AtomicBool::new(false));
                assert_eq!(after.unwrap_err(), Missing::Unanswered);
            }

            let weekly = clock(1000);
            let asked = ask_maintenance(&weekly, &Arc::default());
            wait_joined(&weekly, 1);
            answer_then_close(&weekly, &payload);
            assert_eq!(asked.join().unwrap().unwrap_err(), maintenance);
        }
    }

    #[test]
    fn a_stale_invalid_answer_never_reaches_a_later_round() {
        let clock = clock(1000);
        let first = ask_maintenance(&clock, &Arc::default());
        wait_request(&clock);
        clock.receive(&response(7));
        assert_eq!(first.join().unwrap().unwrap_err(), Missing::Invalid);
        let second = ask_maintenance(&clock, &Arc::default());
        wait_joined(&clock, 2);
        clock.close();
        assert_eq!(second.join().unwrap().unwrap_err(), Missing::Unanswered);
        let after = ask_maintenance(&clock, &Arc::default());
        assert_eq!(after.join().unwrap().unwrap_err(), Missing::Unanswered);
    }

    #[test]
    fn cancellation_outranks_an_answer_published_with_the_close() {
        let clock = clock(1000);
        let cancel = Arc::new(AtomicBool::new(false));
        let asked = ask_maintenance(&clock, &cancel);
        wait_joined(&clock, 1);
        let mut state = clock.lock();
        cancel.store(true, Ordering::SeqCst);
        state.answer = Some((state.round, None));
        state.closed = true;
        drop(state);
        clock.changed.notify_all();
        assert_eq!(asked.join().unwrap().unwrap_err(), Missing::Cancelled);
    }

    #[test]
    fn a_late_invalid_answer_is_still_discarded_before_the_close() {
        let clock = clock(3000);
        let asked = ask_maintenance(&clock, &Arc::default());
        wait_request(&clock);
        let long_ago = Instant::now().checked_sub(Duration::from_secs(10)).unwrap();
        clock.lock().phase = Phase::Sent(long_ago);
        clock.receive(&response(7));
        assert!(clock.lock().answer.is_none());
        clock.close();
        assert_eq!(asked.join().unwrap().unwrap_err(), Missing::Unanswered);
    }
}
