use crate::pcm::{Format, Sink};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub const EINTR: i32 = 4;
pub const EAGAIN: i32 = 11;
pub const EPIPE: i32 = 32;

const WAIT: Duration = Duration::from_millis(20);
const NAP: Duration = Duration::from_millis(5);
const STALL: Duration = Duration::from_secs(2);
const DRAIN_SLACK: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Setup,
    Prepared,
    Running,
    Draining,
    Xrun,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Format,
    Cancelled,
    Stalled,
    Xrun,
    State,
    Errno(i32),
}

pub trait Pcm {
    fn prepare(&mut self) -> Result<(), i32>;
    fn write(&mut self, pcm: &[u8]) -> Result<usize, i32>;
    fn wait(&mut self, limit: Duration) -> Result<bool, i32>;
    fn queued(&mut self) -> Result<u64, i32>;
    fn state(&mut self) -> State;
    fn drain(&mut self) -> Result<(), i32>;
    fn halt(&mut self) -> Result<(), i32>;
    fn now(&mut self) -> Duration;
    fn sleep(&mut self, span: Duration);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    Ready,
    Running,
    Dead,
}

pub struct AlsaSink<P> {
    pcm: P,
    format: Format,
    buffer: u64,
    phase: Phase,
    rest: Vec<u8>,
    fault: Option<Fault>,
}

fn errno(code: i32) -> Fault {
    if code == EPIPE {
        Fault::Xrun
    } else {
        Fault::Errno(code)
    }
}

fn retry(code: i32) -> bool {
    code == EAGAIN || code == EINTR
}

impl<P: Pcm> AlsaSink<P> {
    pub fn new(pcm: P, format: Format, buffer_frames: u32) -> Self {
        Self {
            pcm,
            format,
            buffer: u64::from(buffer_frames),
            phase: Phase::Idle,
            rest: Vec::new(),
            fault: None,
        }
    }

    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }

    pub fn abandon(&mut self) {
        if self.phase == Phase::Running {
            let _ = self.pcm.halt();
        }
        self.rest.clear();
        self.phase = Phase::Idle;
    }

    fn fail(&mut self, fault: Fault) -> bool {
        self.fault = Some(fault);
        if self.phase == Phase::Running {
            let _ = self.pcm.halt();
        }
        self.rest.clear();
        self.phase = Phase::Dead;
        false
    }

    fn span(&self, frames: u64) -> Duration {
        Duration::from_nanos(frames.saturating_mul(1_000_000_000) / u64::from(self.format.rate))
    }

    fn push(&mut self, mut bytes: &[u8], cancel: &AtomicBool) -> bool {
        let frame = self.format.frame_bytes();
        let mut moved = self.pcm.now();
        while !bytes.is_empty() {
            if cancel.load(Ordering::SeqCst) {
                return self.fail(Fault::Cancelled);
            }
            match self.pcm.write(bytes) {
                Ok(frames) if frames > 0 => {
                    bytes = &bytes[(frames * frame).min(bytes.len())..];
                    moved = self.pcm.now();
                    continue;
                }
                Ok(_) => {}
                Err(code) if retry(code) => {}
                Err(code) => return self.fail(errno(code)),
            }
            let tried = self.pcm.now();
            if tried.saturating_sub(moved) >= STALL {
                return self.fail(Fault::Stalled);
            }
            match self.pcm.wait(WAIT) {
                Ok(_) => {}
                Err(code) if retry(code) => {}
                Err(code) => return self.fail(errno(code)),
            }
            let spent = self.pcm.now().saturating_sub(tried);
            if spent < NAP {
                self.pcm.sleep(NAP - spent);
            }
        }
        true
    }

    fn finish(&mut self, cancel: &AtomicBool) -> bool {
        match self.pcm.state() {
            State::Xrun => return self.fail(Fault::Xrun),
            State::Other => return self.fail(Fault::State),
            _ => {}
        }
        let queued = match self.pcm.queued() {
            Ok(frames) => frames.min(self.buffer),
            Err(code) => return self.fail(errno(code)),
        };
        let started = self.pcm.now();
        let limit = self.span(queued) + DRAIN_SLACK;
        match self.pcm.drain() {
            Ok(()) => {}
            Err(code) if retry(code) => {}
            Err(code) => return self.fail(errno(code)),
        }
        loop {
            if cancel.load(Ordering::SeqCst) {
                return self.fail(Fault::Cancelled);
            }
            match self.pcm.state() {
                State::Setup => {
                    self.phase = Phase::Idle;
                    return true;
                }
                State::Xrun => return self.fail(Fault::Xrun),
                State::Other => return self.fail(Fault::State),
                State::Prepared => match self.pcm.drain() {
                    Ok(()) => {}
                    Err(code) if retry(code) => {}
                    Err(code) => return self.fail(errno(code)),
                },
                State::Running | State::Draining => {}
            }
            if self.pcm.now().saturating_sub(started) >= limit {
                return self.fail(Fault::Stalled);
            }
            self.pcm.sleep(NAP);
        }
    }
}

impl<P: Pcm> Sink for AlsaSink<P> {
    fn begin(&mut self, format: Format) {
        if format != self.format {
            self.abandon();
            self.fault = Some(Fault::Format);
            self.phase = Phase::Dead;
            return;
        }
        self.fault = None;
        if self.phase != Phase::Running {
            self.rest.clear();
            self.phase = Phase::Ready;
        }
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        if matches!(self.phase, Phase::Idle | Phase::Dead) {
            return false;
        }
        if cancel.load(Ordering::SeqCst) {
            return self.fail(Fault::Cancelled);
        }
        if self.phase == Phase::Ready {
            if let Err(code) = self.pcm.prepare() {
                return self.fail(errno(code));
            }
            self.phase = Phase::Running;
        }
        let frame = self.format.frame_bytes();
        let mut pcm = pcm;
        if !self.rest.is_empty() {
            let take = pcm.len().min(frame - self.rest.len());
            self.rest.extend_from_slice(&pcm[..take]);
            pcm = &pcm[take..];
            if self.rest.len() < frame {
                return true;
            }
            let whole = std::mem::take(&mut self.rest);
            if !self.push(&whole, cancel) {
                return false;
            }
        }
        let (whole, part) = pcm.split_at(pcm.len() - pcm.len() % frame);
        self.rest.extend_from_slice(part);
        self.push(whole, cancel)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        match self.phase {
            Phase::Idle | Phase::Dead => false,
            Phase::Ready => {
                self.phase = Phase::Idle;
                true
            }
            Phase::Running => {
                self.rest.clear();
                if cancel.load(Ordering::SeqCst) {
                    return self.fail(Fault::Cancelled);
                }
                self.finish(cancel)
            }
        }
    }

    #[cfg(feature = "announce")]
    fn discard(&mut self) {
        self.abandon();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dl2::{self, Dl2},
        output::Output,
        pcm::Attenuated,
    };
    use std::sync::{Arc, Mutex};

    const RATE: u64 = 96_000;
    const FORMAT: Format = dl2::FORMAT;
    const BUFFER: u64 = 7_680;
    const PERIOD: u64 = 960;
    const EBADFD: i32 = 77;
    const EIO: i32 = 5;

    struct Fake {
        time: Duration,
        state: State,
        queued: u64,
        consume: bool,
        accept: usize,
        written: Vec<u8>,
        prepares: usize,
        halts: usize,
        drains: usize,
        sleeps: usize,
        waits: usize,
        capacity: u64,
        start: u64,
        write_error: Option<i32>,
        prepare_error: Option<i32>,
        wait_error: Option<i32>,
        drain_error: Option<i32>,
        queued_error: Option<i32>,
        interrupts: usize,
        stuck: bool,
        zero_writes: bool,
        on_write: Option<(usize, Arc<AtomicBool>)>,
        on_sleep: Option<(usize, Arc<AtomicBool>)>,
        writes: usize,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                time: Duration::ZERO,
                state: State::Setup,
                queued: 0,
                consume: true,
                accept: usize::MAX,
                written: Vec::new(),
                prepares: 0,
                halts: 0,
                drains: 0,
                sleeps: 0,
                waits: 0,
                capacity: BUFFER,
                start: BUFFER,
                write_error: None,
                prepare_error: None,
                wait_error: None,
                drain_error: None,
                queued_error: None,
                interrupts: 0,
                stuck: false,
                zero_writes: false,
                on_write: None,
                on_sleep: None,
                writes: 0,
            }
        }
    }

    impl Fake {
        fn advance(&mut self, span: Duration) {
            self.time += span;
            if !self.consume || !matches!(self.state, State::Running | State::Draining) {
                return;
            }
            let played = (span.as_nanos() * u128::from(RATE) / 1_000_000_000) as u64;
            if played >= self.queued {
                self.queued = 0;
                self.state = if self.state == State::Draining {
                    State::Setup
                } else {
                    State::Xrun
                };
            } else {
                self.queued -= played;
            }
        }

        fn space(&self) -> u64 {
            self.capacity - self.queued
        }
    }

    impl Pcm for Fake {
        fn prepare(&mut self) -> Result<(), i32> {
            if let Some(code) = self.prepare_error {
                return Err(code);
            }
            self.prepares += 1;
            self.state = State::Prepared;
            self.queued = 0;
            Ok(())
        }

        fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
            self.writes += 1;
            if let Some((at, flag)) = &self.on_write
                && self.writes == *at
            {
                flag.store(true, Ordering::SeqCst);
            }
            if let Some(code) = self.write_error {
                return Err(code);
            }
            match self.state {
                State::Xrun => return Err(EPIPE),
                State::Prepared | State::Running => {}
                _ => return Err(EBADFD),
            }
            if self.zero_writes {
                return Ok(0);
            }
            let frames = (pcm.len() / 4).min(self.accept).min(self.space() as usize);
            if frames == 0 {
                return Err(EAGAIN);
            }
            self.written.extend_from_slice(&pcm[..frames * 4]);
            self.queued += frames as u64;
            if self.state == State::Prepared && self.queued >= self.start {
                self.state = State::Running;
            }
            Ok(frames)
        }

        fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
            self.waits += 1;
            if let Some(code) = self.wait_error {
                return Err(code);
            }
            if self.state == State::Xrun {
                return Err(EPIPE);
            }
            if self.space() >= PERIOD {
                return Ok(true);
            }
            let need = PERIOD - self.space();
            let span = Duration::from_nanos(need * 1_000_000_000 / RATE + 1);
            if self.consume && self.state == State::Running && span <= limit {
                self.advance(span);
                return Ok(true);
            }
            self.advance(limit);
            Ok(false)
        }

        fn queued(&mut self) -> Result<u64, i32> {
            match self.queued_error {
                Some(code) => Err(code),
                None => Ok(self.queued),
            }
        }

        fn state(&mut self) -> State {
            self.state
        }

        fn drain(&mut self) -> Result<(), i32> {
            self.drains += 1;
            if let Some(code) = self.drain_error {
                return Err(code);
            }
            if self.interrupts > 0 {
                self.interrupts -= 1;
                return Err(EINTR);
            }
            if self.stuck {
                return Err(EAGAIN);
            }
            match self.state {
                State::Prepared if self.queued == 0 => {
                    self.state = State::Setup;
                    Ok(())
                }
                State::Prepared | State::Running | State::Draining => {
                    self.state = State::Draining;
                    Err(EAGAIN)
                }
                _ => Err(EBADFD),
            }
        }

        fn halt(&mut self) -> Result<(), i32> {
            self.halts += 1;
            self.state = State::Setup;
            self.queued = 0;
            Ok(())
        }

        fn now(&mut self) -> Duration {
            self.time
        }

        fn sleep(&mut self, span: Duration) {
            self.sleeps += 1;
            if let Some((at, flag)) = &self.on_sleep
                && self.sleeps == *at
            {
                flag.store(true, Ordering::SeqCst);
            }
            self.advance(span);
        }
    }

    fn sink(fake: Fake) -> AlsaSink<Fake> {
        AlsaSink::new(fake, FORMAT, BUFFER as u32)
    }

    fn bytes(frames: usize, seed: u8) -> Vec<u8> {
        (0..frames * 4)
            .map(|index| (index as u8).wrapping_mul(7).wrapping_add(seed))
            .collect()
    }

    fn quiet() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn a_long_stream_with_partial_writes_arrives_whole() {
        let cancel = quiet();
        let fake = Fake {
            accept: 7,
            ..Fake::default()
        };
        let mut sink = sink(fake);
        let input = bytes(30_000, 1);
        sink.begin(FORMAT);
        for piece in input.chunks(3_840) {
            assert!(sink.write(piece, &cancel));
        }
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.written, input);
        assert_eq!(sink.pcm.state, State::Setup);
        assert_eq!(sink.pcm.queued, 0);
        assert_eq!((sink.pcm.prepares, sink.pcm.halts), (1, 0));
        assert_eq!(sink.fault(), None);
        assert!(sink.pcm.time >= Duration::from_nanos(30_000 * 1_000_000_000 / RATE - 80_000_000));
    }

    #[test]
    fn a_clip_shorter_than_the_start_threshold_plays_on_drain() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        let input = bytes(100, 3);
        sink.begin(FORMAT);
        assert!(sink.write(&input, &cancel));
        assert_eq!(sink.pcm.state, State::Prepared);
        assert_eq!(sink.pcm.queued, 100);
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.drains, 1);
        assert_eq!(sink.pcm.written, input);
        assert_eq!(sink.pcm.state, State::Setup);
    }

    #[test]
    fn a_stream_of_one_frame_drains() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(1, 9), &cancel));
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.written.len(), 4);
    }

    #[test]
    fn a_stream_without_samples_drains_without_touching_the_device() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        sink.begin(FORMAT);
        assert!(sink.drain(&cancel));
        assert_eq!(
            (sink.pcm.prepares, sink.pcm.drains, sink.pcm.halts),
            (0, 0, 0)
        );
        assert!(!sink.drain(&cancel));
    }

    #[test]
    fn split_frames_are_carried_and_the_carry_stays_small() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        let input = bytes(2_000, 5);
        sink.begin(FORMAT);
        let mut at = 0;
        for size in [1, 2, 3, 5, 7, 11, 13, 4, 6].iter().cycle() {
            if at >= input.len() {
                break;
            }
            let end = (at + size).min(input.len());
            assert!(sink.write(&input[at..end], &cancel));
            assert!(sink.rest.len() < FORMAT.frame_bytes());
            at = end;
        }
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.written, input);
    }

    #[test]
    fn a_trailing_partial_frame_is_dropped_on_drain() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        let mut input = bytes(10, 2);
        input.extend_from_slice(&[1, 2, 3]);
        sink.begin(FORMAT);
        assert!(sink.write(&input, &cancel));
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.written, input[..40]);
        assert!(sink.rest.is_empty());
    }

    #[test]
    fn a_full_buffer_with_no_consumer_stalls_within_the_bound() {
        let cancel = quiet();
        let fake = Fake {
            consume: false,
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        let started = sink.pcm.time;
        assert!(!sink.write(&bytes(20_000, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Stalled));
        let spent = sink.pcm.time - started;
        assert!(spent >= STALL && spent <= STALL + WAIT);
        assert_eq!(sink.pcm.halts, 1);
        assert_eq!(sink.pcm.queued, 0);
        assert!(!sink.write(&bytes(10, 1), &cancel));
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.pcm.halts, 1);
    }

    #[test]
    fn writes_that_accept_nothing_stall_within_the_bound() {
        let cancel = quiet();
        let fake = Fake {
            zero_writes: true,
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(10, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Stalled));
        assert!(sink.pcm.time >= STALL && sink.pcm.time <= STALL + WAIT);
        assert!(sink.pcm.waits <= 410 && sink.pcm.writes <= 410);
    }

    #[test]
    fn progress_resets_the_stall_clock() {
        let cancel = quiet();
        let fake = Fake {
            accept: 1,
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(1_000, 1), &cancel));
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.written.len(), 4_000);
    }

    #[test]
    fn a_cancel_in_the_middle_of_a_write_drops_the_queue_and_the_sink_is_reusable() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut fake = Fake {
            on_write: Some((4, Arc::clone(&cancel))),
            ..Fake::default()
        };
        fake.accept = 100;
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(5_000, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Cancelled));
        assert_eq!(sink.pcm.halts, 1);
        assert_eq!(sink.pcm.queued, 0);
        assert_eq!(sink.pcm.written.len(), 400 * 4);
        assert!(!sink.write(&bytes(10, 1), &cancel));
        assert!(!sink.drain(&cancel));
        cancel.store(false, Ordering::SeqCst);
        let again = bytes(300, 8);
        sink.pcm.written.clear();
        sink.begin(FORMAT);
        assert_eq!(sink.fault(), None);
        assert!(sink.write(&again, &cancel));
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.written, again);
        assert_eq!(sink.pcm.prepares, 2);
    }

    #[test]
    fn a_cancel_before_the_first_write_or_the_drain_touches_nothing_more() {
        let cancel = AtomicBool::new(true);
        let mut sink = sink(Fake::default());
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(10, 1), &cancel));
        assert_eq!(
            (sink.pcm.prepares, sink.pcm.writes, sink.pcm.halts),
            (0, 0, 0)
        );
        let free = quiet();
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(10, 1), &free));
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::Cancelled));
        assert_eq!((sink.pcm.drains, sink.pcm.halts), (0, 1));
    }

    #[test]
    fn a_cancel_during_the_drain_drops_the_queue() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut fake = Fake {
            consume: false,
            ..Fake::default()
        };
        fake.on_sleep = Some((3, Arc::clone(&cancel)));
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::Cancelled));
        assert_eq!((sink.pcm.halts, sink.pcm.queued), (1, 0));
        assert_eq!(sink.pcm.sleeps, 3);
    }

    #[test]
    fn a_drain_that_never_finishes_is_bounded_by_the_queue_plus_the_slack() {
        let cancel = quiet();
        let fake = Fake {
            consume: false,
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(960, 1), &cancel));
        let started = sink.pcm.time;
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::Stalled));
        let spent = sink.pcm.time - started;
        let limit = Duration::from_millis(10) + DRAIN_SLACK;
        assert!(spent >= limit && spent <= limit + NAP);
        assert_eq!((sink.pcm.halts, sink.pcm.queued), (1, 0));
    }

    #[test]
    fn a_failed_queue_query_fails_the_drain_without_starting_it() {
        for (code, fault) in [(EPIPE, Fault::Xrun), (EIO, Fault::Errno(EIO))] {
            let cancel = quiet();
            let fake = Fake {
                queued_error: Some(code),
                ..Fake::default()
            };
            let mut sink = sink(fake);
            sink.begin(FORMAT);
            assert!(sink.write(&bytes(500, 1), &cancel));
            assert!(!sink.drain(&cancel));
            assert_eq!(sink.fault(), Some(fault));
            assert_eq!(
                (sink.pcm.drains, sink.pcm.halts, sink.pcm.queued),
                (0, 1, 0)
            );
            assert_eq!(sink.pcm.state, State::Setup);
        }
    }

    #[test]
    fn an_interrupted_drain_is_reissued_until_the_stream_is_draining() {
        let cancel = quiet();
        let fake = Fake {
            interrupts: 3,
            ..Fake::default()
        };
        let mut sink = sink(fake);
        let input = bytes(500, 1);
        sink.begin(FORMAT);
        assert!(sink.write(&input, &cancel));
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.drains, 4);
        assert_eq!(sink.pcm.written, input);
        assert_eq!(sink.pcm.state, State::Setup);
    }

    #[test]
    fn prepared_after_a_drain_call_is_not_completion() {
        let cancel = quiet();
        let fake = Fake {
            stuck: true,
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        assert_eq!(sink.pcm.state, State::Prepared);
        let started = sink.pcm.time;
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::Stalled));
        assert!(sink.pcm.drains > 2);
        let limit = Duration::from_nanos(500 * 1_000_000_000 / RATE) + DRAIN_SLACK;
        let spent = sink.pcm.time - started;
        assert!(spent >= limit && spent <= limit + NAP);
        assert_eq!((sink.pcm.halts, sink.pcm.queued), (1, 0));
    }

    #[test]
    fn write_errors_drop_and_do_not_recover() {
        let cancel = quiet();
        let fake = Fake {
            write_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(10, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Errno(EIO)));
        assert_eq!((sink.pcm.halts, sink.pcm.prepares), (1, 1));
        sink.pcm.write_error = Some(EPIPE);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(10, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Xrun));
    }

    #[test]
    fn an_underrun_fails_the_next_write_without_recovery() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(7_680, 1), &cancel));
        assert_eq!(sink.pcm.state, State::Running);
        sink.pcm.advance(Duration::from_secs(1));
        assert_eq!(sink.pcm.state, State::Xrun);
        assert!(!sink.write(&bytes(960, 2), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Xrun));
        assert_eq!(sink.pcm.prepares, 1);
        assert_eq!(sink.pcm.halts, 1);
    }

    #[test]
    fn a_wait_error_fails_the_write() {
        let cancel = quiet();
        let mut fake = Fake {
            consume: false,
            ..Fake::default()
        };
        fake.wait_error = Some(EPIPE);
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(9_000, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Xrun));
        assert_eq!(sink.pcm.waits, 1);
        sink.pcm.wait_error = Some(EIO);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(9_000, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Errno(EIO)));
    }

    #[test]
    fn interrupted_and_would_block_results_are_retried() {
        let cancel = quiet();
        let mut fake = Fake {
            consume: false,
            ..Fake::default()
        };
        fake.wait_error = Some(EINTR);
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(9_000, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Stalled));
        assert!(sink.pcm.waits > 1 && sink.pcm.waits <= 410);
        assert!(sink.pcm.time >= STALL && sink.pcm.time <= STALL + WAIT);
    }

    #[test]
    fn a_failed_prepare_fails_the_first_write_and_the_next_stream_retries() {
        let cancel = quiet();
        let fake = Fake {
            prepare_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(10, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Errno(EIO)));
        assert_eq!(sink.pcm.writes, 0);
        sink.pcm.prepare_error = None;
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(10, 1), &cancel));
        assert!(sink.drain(&cancel));
    }

    #[test]
    fn drain_errors_drop_the_queue() {
        let cancel = quiet();
        let fake = Fake {
            drain_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::Errno(EIO)));
        assert_eq!((sink.pcm.halts, sink.pcm.queued), (1, 0));
    }

    #[test]
    fn an_underrun_before_the_drain_is_an_error_and_is_not_recovered() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(7_680, 1), &cancel));
        sink.pcm.advance(Duration::from_secs(1));
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::Xrun));
        assert_eq!((sink.pcm.drains, sink.pcm.prepares), (0, 1));
    }

    #[test]
    fn an_unexpected_state_during_the_drain_fails() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        sink.pcm.state = State::Other;
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::State));
        assert_eq!(sink.pcm.drains, 0);
    }

    #[test]
    fn another_format_is_refused_without_touching_the_device() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        for format in [
            Format {
                rate: 48_000,
                channels: 2,
            },
            Format {
                rate: 96_000,
                channels: 1,
            },
        ] {
            sink.begin(format);
            assert!(!sink.write(&bytes(10, 1), &cancel));
            assert!(!sink.drain(&cancel));
            assert_eq!(sink.fault(), Some(Fault::Format));
        }
        assert_eq!(
            (
                sink.pcm.prepares,
                sink.pcm.writes,
                sink.pcm.halts,
                sink.pcm.drains
            ),
            (0, 0, 0, 0)
        );
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(10, 1), &cancel));
        assert!(sink.drain(&cancel));
    }

    #[test]
    fn a_new_stream_continues_a_running_one_without_a_new_prepare() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        let (first, second) = (bytes(3_000, 1), bytes(2_000, 2));
        sink.begin(FORMAT);
        assert!(sink.write(&first, &cancel));
        sink.begin(FORMAT);
        assert!(sink.write(&second, &cancel));
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.prepares, 1);
        assert_eq!(sink.pcm.written, [first, second].concat());
    }

    #[test]
    fn a_different_format_in_the_middle_drops_the_running_stream() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        sink.begin(Format {
            rate: 8_000,
            channels: 1,
        });
        assert_eq!((sink.pcm.halts, sink.pcm.queued), (1, 0));
        assert!(!sink.write(&bytes(10, 1), &cancel));
    }

    #[test]
    fn abandoning_an_idle_sink_does_not_touch_the_device() {
        let mut sink = sink(Fake::default());
        sink.abandon();
        assert_eq!(sink.pcm.halts, 0);
        let cancel = quiet();
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        sink.abandon();
        assert_eq!((sink.pcm.halts, sink.pcm.queued), (1, 0));
        assert!(!sink.write(&bytes(10, 1), &cancel));
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(10, 1), &cancel));
    }

    #[test]
    fn a_drained_sink_is_reusable_with_a_new_prepare() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        for round in 0..3 {
            let input = bytes(1_500, round);
            sink.pcm.written.clear();
            sink.begin(FORMAT);
            assert!(sink.write(&input, &cancel));
            assert!(sink.drain(&cancel));
            assert_eq!(sink.pcm.written, input);
        }
        assert_eq!(sink.pcm.prepares, 3);
    }

    struct Shared(Arc<Mutex<Fake>>);

    impl Pcm for Shared {
        fn prepare(&mut self) -> Result<(), i32> {
            self.0.lock().unwrap().prepare()
        }
        fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
            self.0.lock().unwrap().write(pcm)
        }
        fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
            self.0.lock().unwrap().wait(limit)
        }
        fn queued(&mut self) -> Result<u64, i32> {
            self.0.lock().unwrap().queued()
        }
        fn state(&mut self) -> State {
            self.0.lock().unwrap().state()
        }
        fn drain(&mut self) -> Result<(), i32> {
            self.0.lock().unwrap().drain()
        }
        fn halt(&mut self) -> Result<(), i32> {
            self.0.lock().unwrap().halt()
        }
        fn now(&mut self) -> Duration {
            self.0.lock().unwrap().now()
        }
        fn sleep(&mut self, span: Duration) {
            self.0.lock().unwrap().sleep(span);
        }
    }

    fn tone() -> Vec<u8> {
        (0..48_000i32)
            .flat_map(|index| ((index * 37 % 2_000 - 1_000) as i16).to_le_bytes())
            .collect()
    }

    fn chain(fake: &Arc<Mutex<Fake>>) -> impl Sink {
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let sink = AlsaSink::new(Shared(Arc::clone(fake)), FORMAT, BUFFER as u32);
        Attenuated::new(Dl2::new(sink, Arc::clone(&output)), output)
    }

    const MONO: Format = Format {
        rate: 48_000,
        channels: 1,
    };

    #[test]
    fn one_second_of_48_khz_mono_through_dl2_is_384000_bytes_of_dual_mono() {
        let fake = Arc::new(Mutex::new(Fake::default()));
        let mut player = chain(&fake);
        let cancel = quiet();
        player.begin(MONO);
        for piece in tone().chunks(4_096) {
            assert!(player.write(piece, &cancel));
        }
        assert!(player.drain(&cancel));
        let fake = fake.lock().unwrap();
        assert_eq!(fake.written.len(), 384_000);
        assert!(fake.written.chunks(4).all(|frame| frame[..2] == frame[2..]));
        assert_eq!(
            (fake.prepares, fake.halts, fake.state),
            (1, 0, State::Setup)
        );
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_cancelled_dl2_stream_is_dropped_and_the_next_one_is_whole() {
        let fake = Arc::new(Mutex::new(Fake::default()));
        let mut player = chain(&fake);
        let stop = Arc::new(AtomicBool::new(false));
        fake.lock().unwrap().on_write = Some((3, Arc::clone(&stop)));
        player.begin(MONO);
        let input = tone();
        let cut = input
            .chunks(4_096)
            .map(|piece| player.write(piece, &stop))
            .position(|played| !played);
        assert!(cut.is_some());
        player.discard();
        {
            let mut fake = fake.lock().unwrap();
            assert_eq!((fake.state, fake.queued), (State::Setup, 0));
            fake.written.clear();
        }
        stop.store(false, Ordering::SeqCst);
        player.begin(MONO);
        for piece in input.chunks(4_096) {
            assert!(player.write(piece, &stop));
        }
        assert!(player.drain(&stop));
        assert_eq!(fake.lock().unwrap().written.len(), 384_000);
    }
}
