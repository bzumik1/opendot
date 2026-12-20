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

#[derive(Debug, Clone, Copy)]
pub struct Sample {
    epoch: u64,
    taken: Instant,
}

impl Sample {
    pub fn now(&self) -> Duration {
        Duration::from_secs(self.epoch) + self.taken.elapsed()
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
        let deadline = Instant::now() + self.patience;
        let mut joined = None;
        let mut state = self.lock();
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(Missing::Cancelled);
            }
            if state.closed {
                return Err(Missing::Unanswered);
            }
            if let Some((round, sample)) = state.answer
                && joined.is_some_and(|joined| round >= joined)
            {
                return sample.ok_or(Missing::Invalid);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Missing::Unanswered);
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
        let sample = self.sample(cancel)?;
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
    pub fn maintain(
        &self,
        running: &bootctl::RunningSystem,
        approvals: bootctl_ubi::maintenance::Approvals<'_>,
        dir: &std::path::Path,
        uptime: impl Fn() -> Option<Duration>,
        cancel: &AtomicBool,
    ) -> io::Result<bool> {
        let sample = self
            .maintenance_sample(*running.boot_id(), &uptime, cancel)
            .map_err(|why| {
                io::Error::from(match why {
                    Missing::Cancelled => io::ErrorKind::Interrupted,
                    Missing::Invalid => io::ErrorKind::InvalidData,
                    Missing::Unanswered => io::ErrorKind::NotConnected,
                })
            })?;
        let now = uptime().ok_or(io::ErrorKind::InvalidData)?;
        if cancel.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.lock().closed {
            return Err(io::ErrorKind::NotConnected.into());
        }
        approvals.poll(dir, sample, now, running)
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

    #[cfg(feature = "weekly-lab")]
    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    pub fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_all();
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

    pub fn answering(epoch: u64) -> Arc<Clock> {
        let clock = Arc::new(Clock::pair(Duration::from_secs(1)).unwrap().0);
        let home = Arc::downgrade(&clock);
        thread::spawn(move || {
            while let Some(clock) = home.upgrade() {
                if clock.take_request() {
                    clock.receive(&response(epoch as u32));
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
}
