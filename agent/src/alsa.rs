use crate::pcm::{Format, Sink};
use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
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
    Halt(i32),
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
    halted: Option<i32>,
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
            halted: None,
        }
    }

    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }

    pub fn halt_error(&self) -> Option<i32> {
        self.halted
    }

    #[cfg(feature = "speaker-output")]
    pub fn holds_less(&mut self, frames: u64) -> bool {
        self.phase == Phase::Running
            && self.pcm.state() == State::Running
            && self.pcm.queued().is_ok_and(|queued| queued < frames)
    }

    #[cfg(feature = "speaker-output")]
    pub fn runs_out(&mut self, frames: u64, resumed: bool) -> bool {
        self.phase == Phase::Running
            && match self.pcm.state() {
                State::Running => self.holds_less(frames),
                State::Prepared => resumed,
                State::Xrun => true,
                _ => false,
            }
    }

    #[cfg(feature = "speaker-output")]
    pub fn into_pcm(self) -> P {
        self.pcm
    }

    fn stop(&mut self) {
        if self.phase != Phase::Running {
            return;
        }
        if let Err(code) = self.pcm.halt() {
            self.halted.get_or_insert(code);
            self.fault.get_or_insert(Fault::Halt(code));
        }
    }

    pub fn abandon(&mut self) {
        self.stop();
        self.rest.clear();
        self.phase = if self.halted.is_some() {
            Phase::Dead
        } else {
            Phase::Idle
        };
    }

    fn fail(&mut self, fault: Fault) -> bool {
        self.fault = Some(fault);
        self.stop();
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
        if let Some(code) = self.halted {
            self.rest.clear();
            self.fault = Some(Fault::Halt(code));
            self.phase = Phase::Dead;
            return;
        }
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

    #[cfg(feature = "announce")]
    fn started(&mut self) -> bool {
        self.phase == Phase::Running && matches!(self.pcm.state(), State::Running | State::Draining)
    }

    fn healthy(&self) -> bool {
        self.halted.is_none()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub fault: Option<Fault>,
    pub halt: Option<i32>,
}

pub struct Reported<P> {
    sink: AlsaSink<P>,
    report: Arc<Mutex<Report>>,
}

impl<P: Pcm> Reported<P> {
    pub fn new(sink: AlsaSink<P>, report: Arc<Mutex<Report>>) -> Self {
        Self { sink, report }
    }

    fn record(&self, played: bool) -> bool {
        let halt = self.sink.halt_error();
        if !played || halt.is_some() {
            let mut report = self.report.lock().unwrap_or_else(PoisonError::into_inner);
            report.fault = self.sink.fault();
            report.halt = halt;
        }
        played
    }
}

impl<P: Pcm> Sink for Reported<P> {
    fn begin(&mut self, format: Format) {
        self.sink.begin(format);
        self.record(true);
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        let played = self.sink.write(pcm, cancel);
        self.record(played)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        let played = self.sink.drain(cancel);
        self.record(played)
    }

    #[cfg(feature = "announce")]
    fn discard(&mut self) {
        self.sink.discard();
        self.record(true);
    }

    #[cfg(feature = "announce")]
    fn started(&mut self) -> bool {
        self.sink.started()
    }

    #[cfg(feature = "announce")]
    fn keep(&mut self, cancel: &AtomicBool) -> bool {
        self.sink.keep(cancel)
    }

    fn healthy(&self) -> bool {
        self.sink.healthy()
    }

    fn owns_volume(&self) -> bool {
        self.sink.owns_volume()
    }
}

pub fn conclude(
    result: Result<u64, String>,
    report: Report,
    errno: Option<i32>,
    frames: u64,
) -> Result<(u64, u64), String> {
    let Report { fault, halt } = report;
    match result {
        Ok(_) if halt.is_some() => Err(format!(
            "halt failed (fault {fault:?}, halt {halt:?}, errno {errno:?})"
        )),
        Ok(bytes) => Ok((bytes, frames)),
        Err(error) => Err(format!(
            "{error} (fault {fault:?}, halt {halt:?}, errno {errno:?})"
        )),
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
        halt_error: Option<i32>,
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
                halt_error: None,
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
            if let Some(code) = self.halt_error {
                return Err(code);
            }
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

    fn refuses_every_new_stream(sink: &mut AlsaSink<Fake>, code: i32) {
        let cancel = quiet();
        let seen = (
            sink.pcm.prepares,
            sink.pcm.writes,
            sink.pcm.drains,
            sink.pcm.halts,
        );
        for format in [FORMAT, MONO] {
            sink.begin(format);
            assert_eq!(sink.fault(), Some(Fault::Halt(code)));
            assert_eq!(sink.halt_error(), Some(code));
            assert!(!sink.write(&bytes(10, 1), &cancel));
            assert!(!sink.drain(&cancel));
            sink.abandon();
            assert_eq!(sink.halt_error(), Some(code));
        }
        assert_eq!(
            (
                sink.pcm.prepares,
                sink.pcm.writes,
                sink.pcm.drains,
                sink.pcm.halts
            ),
            seen
        );
    }

    #[test]
    fn a_failed_halt_on_cancel_is_latched_and_refuses_the_next_stream() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut fake = Fake {
            on_write: Some((4, Arc::clone(&cancel))),
            halt_error: Some(EIO),
            ..Fake::default()
        };
        fake.accept = 100;
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(5_000, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Cancelled));
        assert_eq!(sink.halt_error(), Some(EIO));
        assert_eq!(sink.pcm.halts, 1);
        cancel.store(false, Ordering::SeqCst);
        sink.pcm.halt_error = None;
        refuses_every_new_stream(&mut sink, EIO);
        assert_eq!(sink.pcm.halts, 1);
        assert_eq!(sink.pcm.prepares, 1);
    }

    #[test]
    fn a_failed_halt_after_a_stall_or_a_drain_failure_is_latched() {
        let cancel = quiet();
        let stalled = Fake {
            consume: false,
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = sink(stalled);
        sink.begin(FORMAT);
        assert!(!sink.write(&bytes(20_000, 1), &cancel));
        assert_eq!(sink.fault(), Some(Fault::Stalled));
        assert_eq!(sink.halt_error(), Some(EIO));
        sink.pcm.halt_error = None;
        refuses_every_new_stream(&mut sink, EIO);

        let broken = Fake {
            drain_error: Some(EBADFD),
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = self::sink(broken);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::Errno(EBADFD)));
        assert_eq!(sink.halt_error(), Some(EIO));
        refuses_every_new_stream(&mut sink, EIO);
    }

    #[test]
    fn a_failed_discard_halt_is_visible_and_survives_begin_and_reuse() {
        let cancel = quiet();
        let fake = Fake {
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        assert_eq!(sink.fault(), None);
        sink.abandon();
        assert_eq!(sink.fault(), Some(Fault::Halt(EIO)));
        assert_eq!(sink.halt_error(), Some(EIO));
        assert_eq!(sink.pcm.halts, 1);
        sink.pcm.halt_error = None;
        refuses_every_new_stream(&mut sink, EIO);
        assert_eq!(sink.pcm.halts, 1);
    }

    #[test]
    fn a_failed_halt_on_a_format_change_is_latched() {
        let cancel = quiet();
        let fake = Fake {
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        sink.begin(Format {
            rate: 8_000,
            channels: 1,
        });
        assert_eq!(sink.halt_error(), Some(EIO));
        assert!(!sink.write(&bytes(10, 1), &cancel));
        refuses_every_new_stream(&mut sink, EIO);
    }

    #[test]
    fn the_first_failed_halt_is_kept() {
        let cancel = quiet();
        let fake = Fake {
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = sink(fake);
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        sink.abandon();
        sink.pcm.halt_error = Some(EBADFD);
        sink.abandon();
        assert_eq!(sink.halt_error(), Some(EIO));
        assert_eq!(sink.fault(), Some(Fault::Halt(EIO)));
    }

    #[test]
    fn a_successful_halt_leaves_no_latch_and_the_sink_is_reusable() {
        let cancel = quiet();
        let mut sink = sink(Fake::default());
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(500, 1), &cancel));
        sink.abandon();
        assert_eq!((sink.fault(), sink.halt_error()), (None, None));
        let again = bytes(300, 4);
        sink.pcm.written.clear();
        sink.begin(FORMAT);
        assert_eq!((sink.fault(), sink.halt_error()), (None, None));
        assert!(sink.write(&again, &cancel));
        assert!(sink.drain(&cancel));
        assert_eq!(sink.pcm.written, again);
        assert_eq!((sink.pcm.prepares, sink.pcm.halts), (2, 1));
        assert_eq!(sink.fault(), None);
    }

    #[test]
    fn a_failed_halt_is_not_masked_by_the_cancel_that_caused_it_until_begin() {
        let cancel = AtomicBool::new(true);
        let fake = Fake {
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let mut sink = sink(fake);
        let free = quiet();
        sink.begin(FORMAT);
        assert!(sink.write(&bytes(10, 1), &free));
        assert!(!sink.drain(&cancel));
        assert_eq!(sink.fault(), Some(Fault::Cancelled));
        assert_eq!(sink.halt_error(), Some(EIO));
        sink.begin(FORMAT);
        assert_eq!(sink.fault(), Some(Fault::Halt(EIO)));
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_failed_discard_halt_through_the_dl2_chain_refuses_the_next_stream() {
        let fake = Arc::new(Mutex::new(Fake::default()));
        let mut player = chain(&fake);
        let cancel = quiet();
        player.begin(MONO);
        assert!(player.write(&tone()[..4_096], &cancel));
        fake.lock().unwrap().halt_error = Some(EIO);
        player.discard();
        fake.lock().unwrap().halt_error = None;
        let (prepares, writes, drains) = {
            let fake = fake.lock().unwrap();
            assert_eq!(fake.halts, 1);
            (fake.prepares, fake.writes, fake.drains)
        };
        player.begin(MONO);
        assert!(!player.write(&tone()[..4_096], &cancel));
        assert!(!player.drain(&cancel));
        let fake = fake.lock().unwrap();
        assert_eq!(
            (fake.prepares, fake.writes, fake.drains, fake.halts),
            (prepares, writes, drains, 1)
        );
    }

    type Stack = (Box<dyn Sink>, Arc<Mutex<Report>>);

    fn stack(fake: &Arc<Mutex<Fake>>) -> Stack {
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let report = Arc::new(Mutex::new(Report::default()));
        let sink = Reported::new(
            AlsaSink::new(Shared(Arc::clone(fake)), FORMAT, BUFFER as u32),
            Arc::clone(&report),
        );
        let player = Attenuated::new(Dl2::new(sink, Arc::clone(&output)), output);
        (Box::new(player), report)
    }

    #[cfg(feature = "announce")]
    #[test]
    fn the_start_is_told_by_the_write_that_starts_the_device() {
        for stacked in [stack, captured] {
            let fake = Arc::new(Mutex::new(Fake::default()));
            let (mut player, _) = stacked(&fake);
            let cancel = quiet();
            player.begin(MONO);
            let mut pieces = 0;
            while !player.started() {
                assert_ne!(fake.lock().unwrap().state, State::Running);
                assert!(player.write(&[1; 480], &cancel));
                pieces += 1;
                assert!(pieces <= 17, "the device starts later than it did");
            }
            assert_eq!(fake.lock().unwrap().state, State::Running);
            assert_eq!(pieces, 17);
        }
    }

    fn captured(fake: &Arc<Mutex<Fake>>) -> Stack {
        let (inner, report) = stack(fake);
        static CAPTURES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "sink-health-{}-{}",
            std::process::id(),
            CAPTURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let capture = crate::announce::Capture::create(inner, &path).unwrap();
        std::fs::remove_file(&path).unwrap();
        (Box::new(capture), report)
    }

    type StackBuilder = fn(&Arc<Mutex<Fake>>) -> Stack;
    const STACKS: [StackBuilder; 2] = [stack, captured];

    fn feed(player: &mut dyn Sink, cancel: &AtomicBool) {
        player.begin(MONO);
        for piece in tone().chunks(4_096).take(8) {
            assert!(player.write(piece, cancel));
        }
    }

    #[test]
    fn a_fresh_sink_is_healthy_alone_and_through_every_wrapper() {
        assert!(sink(Fake::default()).healthy());
        for build in STACKS {
            let fake = Arc::new(Mutex::new(Fake::default()));
            let (player, _) = build(&fake);
            assert!(player.healthy());
        }
    }

    #[test]
    fn a_failed_discard_halt_makes_every_wrapper_unhealthy_for_good() {
        for build in STACKS {
            let fake = Arc::new(Mutex::new(Fake::default()));
            let (mut player, report) = build(&fake);
            let cancel = quiet();
            feed(&mut *player, &cancel);
            assert!(player.healthy());
            fake.lock().unwrap().halt_error = Some(EIO);
            player.discard();
            assert_eq!(fake.lock().unwrap().halts, 1);
            assert!(!player.healthy());
            assert_eq!(report.lock().unwrap().halt, Some(EIO));
            fake.lock().unwrap().halt_error = None;
            assert!(!player.healthy());
            player.begin(MONO);
            assert!(!player.healthy());
            assert!(!player.write(&tone()[..4_096], &cancel));
            assert!(!player.drain(&cancel));
            player.discard();
            assert!(!player.healthy());
            assert_eq!(fake.lock().unwrap().halts, 1);
        }
    }

    #[test]
    fn a_failed_halt_on_cancel_makes_the_sink_unhealthy_alone_and_in_the_chain() {
        let cancel = Arc::new(AtomicBool::new(false));
        let fake = Fake {
            on_write: Some((4, Arc::clone(&cancel))),
            halt_error: Some(EIO),
            accept: 100,
            ..Fake::default()
        };
        let mut alone = sink(fake);
        alone.begin(FORMAT);
        assert!(alone.healthy());
        assert!(!alone.write(&bytes(5_000, 1), &cancel));
        assert_eq!(alone.fault(), Some(Fault::Cancelled));
        assert!(!alone.healthy());
        alone.pcm.halt_error = None;
        assert!(!alone.healthy());

        for build in STACKS {
            let fake = Arc::new(Mutex::new(Fake::default()));
            let (mut player, _) = build(&fake);
            let cancel = Arc::new(AtomicBool::new(false));
            feed(&mut *player, &cancel);
            {
                let mut fake = fake.lock().unwrap();
                fake.on_write = Some((fake.writes + 2, Arc::clone(&cancel)));
                fake.halt_error = Some(EIO);
            }
            assert!(!player.write(&tone()[..16_384], &cancel));
            assert!(cancel.load(Ordering::SeqCst));
            assert_eq!(fake.lock().unwrap().halts, 1);
            assert!(!player.healthy());
            fake.lock().unwrap().halt_error = None;
            cancel.store(false, Ordering::SeqCst);
            assert!(!player.healthy());
        }
    }

    #[test]
    fn a_recoverable_underrun_leaves_every_wrapper_healthy() {
        for build in STACKS {
            let fake = Arc::new(Mutex::new(Fake::default()));
            let (mut player, report) = build(&fake);
            let cancel = quiet();
            feed(&mut *player, &cancel);
            fake.lock().unwrap().advance(Duration::from_secs(1));
            assert_eq!(fake.lock().unwrap().state, State::Xrun);
            assert!(!player.write(&tone()[..4_096], &cancel));
            assert!(player.healthy());
            assert_eq!(report.lock().unwrap().fault, Some(Fault::Xrun));
            assert_eq!(report.lock().unwrap().halt, None);
            assert_eq!(fake.lock().unwrap().halts, 1);
            player.discard();
            assert!(player.healthy());
            let written = fake.lock().unwrap().written.len();
            feed(&mut *player, &cancel);
            assert!(player.drain(&cancel));
            assert!(player.healthy());
            assert!(fake.lock().unwrap().written.len() > written);
        }
    }

    #[test]
    fn a_cancelled_stream_with_a_working_halt_leaves_every_wrapper_healthy() {
        for build in STACKS {
            let fake = Arc::new(Mutex::new(Fake::default()));
            let (mut player, report) = build(&fake);
            let cancel = AtomicBool::new(false);
            feed(&mut *player, &cancel);
            cancel.store(true, Ordering::SeqCst);
            assert!(!player.write(&tone()[..4_096], &cancel));
            assert!(player.healthy());
            assert_eq!(report.lock().unwrap().halt, None);
            player.discard();
            assert!(player.healthy());
            assert_eq!(fake.lock().unwrap().halts, 1);
            cancel.store(false, Ordering::SeqCst);
            let written = fake.lock().unwrap().written.len();
            feed(&mut *player, &cancel);
            assert!(player.drain(&cancel));
            assert!(player.healthy());
            assert!(fake.lock().unwrap().written.len() > written);
        }
    }

    fn reported(fake: Fake) -> (Reported<Fake>, Arc<Mutex<Report>>) {
        let report = Arc::new(Mutex::new(Report::default()));
        let sink = Reported::new(sink(fake), Arc::clone(&report));
        (sink, report)
    }

    fn seen(report: &Arc<Mutex<Report>>) -> Report {
        *report.lock().unwrap()
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_failed_halt_on_cancel_is_reported_and_fails_the_run() {
        let fake = Fake {
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let (mut reported, report) = reported(fake);
        let cancel = quiet();
        reported.begin(FORMAT);
        assert!(reported.write(&bytes(500, 1), &cancel));
        assert_eq!(seen(&report), Report::default());
        reported.discard();
        let halted = Report {
            fault: Some(Fault::Halt(EIO)),
            halt: Some(EIO),
        };
        assert_eq!(seen(&report), halted);
        let error = conclude(Err("cancelled".into()), halted, Some(EIO), 0).unwrap_err();
        assert!(error.starts_with("cancelled ("));
        assert!(error.contains("halt Some(5)") && error.contains("Halt(5)"));
        let error = conclude(Ok(1_000), halted, Some(EIO), 500).unwrap_err();
        assert!(error.starts_with("halt failed ("));
    }

    #[test]
    fn a_failed_halt_after_a_cancelled_write_keeps_both_faults() {
        let fake = Fake {
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let (mut reported, report) = reported(fake);
        let cancel = quiet();
        reported.begin(FORMAT);
        assert!(reported.write(&bytes(500, 1), &cancel));
        cancel.store(true, Ordering::SeqCst);
        assert!(!reported.write(&bytes(500, 1), &cancel));
        assert_eq!(
            seen(&report),
            Report {
                fault: Some(Fault::Cancelled),
                halt: Some(EIO)
            }
        );
    }

    #[test]
    fn the_report_keeps_the_halt_across_a_new_stream() {
        let fake = Fake {
            halt_error: Some(EIO),
            ..Fake::default()
        };
        let (mut reported, report) = reported(fake);
        let cancel = quiet();
        reported.begin(FORMAT);
        assert!(reported.write(&bytes(500, 1), &cancel));
        cancel.store(true, Ordering::SeqCst);
        assert!(!reported.write(&bytes(500, 1), &cancel));
        cancel.store(false, Ordering::SeqCst);
        reported.begin(FORMAT);
        assert!(!reported.write(&bytes(500, 1), &cancel));
        assert!(!reported.drain(&cancel));
        assert_eq!(
            seen(&report),
            Report {
                fault: Some(Fault::Halt(EIO)),
                halt: Some(EIO)
            }
        );
        assert_eq!(
            (reported.sink.pcm.prepares, reported.sink.pcm.halts),
            (1, 1)
        );
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_successful_discard_reports_nothing_and_the_sink_is_reused() {
        let (mut reported, report) = reported(Fake::default());
        let cancel = quiet();
        reported.begin(FORMAT);
        assert!(reported.write(&bytes(500, 1), &cancel));
        reported.discard();
        assert_eq!(seen(&report), Report::default());
        reported.begin(FORMAT);
        assert!(reported.write(&bytes(500, 2), &cancel));
        assert!(reported.drain(&cancel));
        assert_eq!(seen(&report), Report::default());
        assert_eq!(
            (reported.sink.pcm.prepares, reported.sink.pcm.halts),
            (2, 1)
        );
        assert_eq!(
            conclude(Ok(1_000), seen(&report), None, 500),
            Ok((1_000, 500))
        );
    }

    #[test]
    fn failures_without_a_halt_keep_their_message_and_gain_the_halt_field() {
        let report = Report {
            fault: Some(Fault::Xrun),
            halt: None,
        };
        let error = conclude(Err("playback failed".into()), report, Some(EPIPE), 0).unwrap_err();
        assert_eq!(
            error,
            "playback failed (fault Some(Xrun), halt None, errno Some(32))"
        );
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
