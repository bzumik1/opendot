use std::sync::{Arc, Mutex};
use std::time::Duration;

use voice_input::capture::{CapturePcm, Fault, Reader};
use voice_input::pointer::{Error, Observation, Timing};
use voice_input::{Captured, FRAME_BYTES, MAX_PERIOD_FRAMES};

const TRIGGER: u64 = 7_000_000_000;
const PERIOD: usize = 960;
const BUFFER: usize = 7_680;
const PERIOD_NS: u64 = 10_000_000;
const BYTES: usize = PERIOD * FRAME_BYTES;
const DIRTY: u8 = 0xa5;
const FAULTS: [Fault; 9] = [
    Fault::Geometry,
    Fault::Buffer,
    Fault::Timeout,
    Fault::Xrun,
    Fault::State,
    Fault::Short(7),
    Fault::Clock(Error::Step),
    Fault::Errno(4),
    Fault::Errno(19),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Call {
    Wait(Duration),
    Status,
    Read(usize),
    Halt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Wait,
    Status,
    Read(usize),
    Halt,
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<Call>>>);

impl Recorder {
    fn push(&self, call: Call) {
        self.0.lock().unwrap().push(call);
    }

    fn take(&self) -> Vec<Step> {
        std::mem::take(&mut *self.0.lock().unwrap())
            .into_iter()
            .map(|call| match call {
                Call::Wait(limit) => {
                    assert!(limit > Duration::ZERO, "{limit:?}");
                    assert!(limit < Duration::from_millis(100), "{limit:?}");
                    Step::Wait
                }
                Call::Status => Step::Status,
                Call::Read(len) => Step::Read(len),
                Call::Halt => Step::Halt,
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
struct Cycle {
    wait: Result<bool, Fault>,
    status: Result<Observation, Fault>,
    read: Result<usize, Fault>,
}

struct Pcm {
    recorder: Recorder,
    cycles: Vec<Cycle>,
    waits: usize,
    halt: Result<(), Fault>,
}

impl Pcm {
    fn cycle(&self) -> (usize, Cycle) {
        let index = self.waits.clamp(1, self.cycles.len()) - 1;
        (index, self.cycles[index])
    }
}

impl CapturePcm for Pcm {
    fn wait(&mut self, limit: Duration) -> Result<bool, Fault> {
        self.recorder.push(Call::Wait(limit));
        self.waits += 1;
        self.cycle().1.wait
    }

    fn status(&mut self) -> Result<Observation, Fault> {
        self.recorder.push(Call::Status);
        self.cycle().1.status
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, Fault> {
        self.recorder.push(Call::Read(bytes.len()));
        let (index, cycle) = self.cycle();
        bytes.copy_from_slice(&samples(index, bytes.len()));
        cycle.read
    }

    fn halt(&mut self) -> Result<(), Fault> {
        self.recorder.push(Call::Halt);
        self.halt
    }
}

fn samples(index: usize, len: usize) -> Vec<u8> {
    (0..len)
        .map(|byte| ((index * 31 + byte) % 251 + 1) as u8)
        .collect()
}

fn at(periods: u64, avail: usize) -> Observation {
    let status_ns = TRIGGER + periods * PERIOD_NS;
    Observation {
        trigger_ns: TRIGGER,
        status_ns,
        queried_ns: status_ns,
        avail: avail as u64,
        avail_max: avail as u64,
    }
}

fn ready(status: Observation) -> Cycle {
    Cycle {
        wait: Ok(true),
        status: Ok(status),
        read: Ok(PERIOD),
    }
}

fn steady(count: u64) -> Vec<Cycle> {
    (1..=count).map(|n| ready(at(n, PERIOD))).collect()
}

fn pcm(cycles: Vec<Cycle>, halt: Result<(), Fault>) -> (Pcm, Recorder) {
    let recorder = Recorder::default();
    let pcm = Pcm {
        recorder: recorder.clone(),
        cycles,
        waits: 0,
        halt,
    };
    (pcm, recorder)
}

fn open(cycles: Vec<Cycle>, halt: Result<(), Fault>) -> (Reader<Pcm>, Recorder) {
    let (pcm, recorder) = pcm(cycles, halt);
    let reader = Reader::new(pcm, PERIOD, BUFFER).unwrap();
    assert_eq!(recorder.take(), []);
    (reader, recorder)
}

fn exact(periods: u64) -> Timing {
    Timing {
        end: Captured {
            mono_ns: TRIGGER + periods * PERIOD_NS,
            uncertainty_ns: 0,
        },
        residual_ns: 0,
    }
}

fn delivers(reader: &mut Reader<Pcm>, recorder: &Recorder, index: usize) {
    let mut bytes = vec![DIRTY; BYTES];
    assert_eq!(reader.period(&mut bytes), Ok(exact(index as u64 + 1)));
    assert!(bytes == samples(index, BYTES), "period {index}");
    assert_eq!(
        recorder.take(),
        [Step::Wait, Step::Status, Step::Read(BYTES)]
    );
}

fn refuses(reader: &mut Reader<Pcm>, len: usize, fault: Fault) {
    let mut bytes = vec![DIRTY; len];
    assert_eq!(reader.period(&mut bytes), Err(fault));
    assert!(bytes.iter().all(|&byte| byte == 0), "{fault:?}");
}

fn stays_closed(mut reader: Reader<Pcm>, recorder: &Recorder, fault: Fault) {
    for len in [BYTES, BYTES, BYTES - 1] {
        refuses(&mut reader, len, fault);
    }
    for _ in 0..2 {
        let _ = reader.halt();
        refuses(&mut reader, BYTES, fault);
    }
    drop(reader);
    assert_eq!(recorder.take(), []);
}

fn fails(cycles: Vec<Cycle>, halt: Result<(), Fault>, fault: Fault, steps: &[Step]) {
    let last = cycles.len() - 1;
    let (mut reader, recorder) = open(cycles, halt);
    for index in 0..last {
        delivers(&mut reader, &recorder, index);
    }
    refuses(&mut reader, BYTES, fault);
    assert_eq!(recorder.take(), steps, "{fault:?}");
    stays_closed(reader, &recorder, fault);
}

fn fails_at_start_and_later(change: impl Fn(&mut Cycle), fault: Fault, steps: &[Step]) {
    for count in [1, 3] {
        let mut cycles = steady(count);
        change(cycles.last_mut().unwrap());
        fails(cycles, Ok(()), fault, steps);
    }
}

#[test]
fn steady_periods_are_read_whole_and_in_order() {
    let (mut reader, recorder) = open(steady(50), Ok(()));
    for index in 0..50 {
        delivers(&mut reader, &recorder, index);
    }
    drop(reader);
    assert_eq!(recorder.take(), [Step::Halt]);
}

#[test]
fn backlog_is_drained_one_dated_period_at_a_time() {
    let cycles = [(4, 4), (4, 3), (4, 2), (4, 1), (5, 1)]
        .map(|(periods, queued)| ready(at(periods, queued * PERIOD)))
        .to_vec();
    let (mut reader, recorder) = open(cycles, Ok(()));
    for index in 0..5 {
        delivers(&mut reader, &recorder, index);
    }
}

#[test]
fn full_buffer_is_still_readable() {
    let queued = BUFFER / PERIOD;
    let (mut reader, recorder) = open(vec![ready(at(queued as u64, BUFFER))], Ok(()));
    delivers(&mut reader, &recorder, 0);
}

#[test]
fn geometry_limits_are_inclusive() {
    for (period, buffer, elapsed_ns) in [
        (1, 1, 10_417),
        (PERIOD, PERIOD, PERIOD_NS),
        (MAX_PERIOD_FRAMES, MAX_PERIOD_FRAMES, 5 * PERIOD_NS),
    ] {
        let mut status = at(0, period);
        status.status_ns += elapsed_ns;
        status.queried_ns += elapsed_ns;
        let mut cycle = ready(status);
        cycle.read = Ok(period);
        let (pcm, recorder) = pcm(vec![cycle], Ok(()));
        let mut reader = Reader::new(pcm, period, buffer).unwrap();
        let mut bytes = vec![DIRTY; period * FRAME_BYTES];
        let timing = reader.period(&mut bytes).unwrap();
        assert_eq!(timing.end.mono_ns, TRIGGER + elapsed_ns);
        assert!(bytes == samples(0, bytes.len()));
        assert_eq!(
            recorder.take(),
            [Step::Wait, Step::Status, Step::Read(bytes.len())]
        );
    }
}

#[test]
fn wrong_geometry_never_starts_a_capture() {
    for (period, buffer) in [
        (0, 0),
        (0, BUFFER),
        (PERIOD, 0),
        (PERIOD, PERIOD - 1),
        (MAX_PERIOD_FRAMES + 1, 2 * MAX_PERIOD_FRAMES),
        (usize::MAX, usize::MAX),
    ] {
        let (pcm, recorder) = pcm(steady(1), Ok(()));
        let result = Reader::new(pcm, period, buffer);
        assert_eq!(result.err(), Some(Fault::Geometry), "{period} {buffer}");
        let steps = recorder.take();
        assert!(steps.len() <= 1, "{steps:?}");
        assert!(steps.iter().all(|&step| step == Step::Halt), "{steps:?}");
    }
}

#[test]
fn wrong_byte_length_closes_the_reader_before_the_device_is_asked() {
    for len in [
        0,
        1,
        PERIOD,
        BYTES - FRAME_BYTES,
        BYTES - 1,
        BYTES + 1,
        BYTES + FRAME_BYTES,
        2 * BYTES,
    ] {
        for good in [0, 2] {
            let (mut reader, recorder) = open(steady(3), Ok(()));
            for index in 0..good {
                delivers(&mut reader, &recorder, index);
            }
            refuses(&mut reader, len, Fault::Buffer);
            assert_eq!(recorder.take(), [Step::Halt]);
            stays_closed(reader, &recorder, Fault::Buffer);
        }
    }
}

#[test]
fn wait_faults_pass_through() {
    for fault in FAULTS {
        fails_at_start_and_later(
            |cycle| cycle.wait = Err(fault),
            fault,
            &[Step::Wait, Step::Halt],
        );
    }
}

#[test]
fn an_expired_wait_is_a_timeout() {
    fails_at_start_and_later(
        |cycle| cycle.wait = Ok(false),
        Fault::Timeout,
        &[Step::Wait, Step::Halt],
    );
}

#[test]
fn status_faults_pass_through() {
    for fault in FAULTS {
        fails_at_start_and_later(
            |cycle| cycle.status = Err(fault),
            fault,
            &[Step::Wait, Step::Status, Step::Halt],
        );
    }
}

#[test]
fn read_faults_pass_through_and_erase_what_was_copied() {
    for fault in FAULTS {
        fails_at_start_and_later(
            |cycle| cycle.read = Err(fault),
            fault,
            &[Step::Wait, Step::Status, Step::Read(BYTES), Step::Halt],
        );
    }
}

#[test]
fn any_other_frame_count_is_a_fault_without_a_second_read() {
    for frames in [0, 1, PERIOD - 1, PERIOD + 1, BYTES, usize::MAX] {
        fails_at_start_and_later(
            |cycle| cycle.read = Ok(frames),
            Fault::Short(frames),
            &[Step::Wait, Step::Status, Step::Read(BYTES), Step::Halt],
        );
    }
}

#[test]
fn bad_clock_stops_before_the_read() {
    let good = at(1, PERIOD);
    for (status, error) in [
        (
            Observation {
                trigger_ns: 0,
                ..good
            },
            Error::ZeroTimestamp,
        ),
        (
            Observation {
                queried_ns: good.status_ns + 5_000_001,
                ..good
            },
            Error::StaleStatus,
        ),
        (at(1, PERIOD - 1), Error::ShortAvail),
        (at(8, BUFFER + 1), Error::AvailBeyondBuffer),
    ] {
        fails(
            vec![ready(status)],
            Ok(()),
            Fault::Clock(error),
            &[Step::Wait, Step::Status, Step::Halt],
        );
    }
}

#[test]
fn clock_is_checked_against_the_previous_period() {
    let mut restarted = at(2, PERIOD);
    restarted.trigger_ns += 1;
    for (status, error) in [
        (at(1, PERIOD), Error::RepeatMismatch),
        (restarted, Error::TriggerChanged),
    ] {
        fails(
            vec![ready(at(1, PERIOD)), ready(status)],
            Ok(()),
            Fault::Clock(error),
            &[Step::Wait, Step::Status, Step::Halt],
        );
    }
}

#[test]
fn halt_failure_never_replaces_the_first_fault() {
    let halt = Err(Fault::Errno(5));
    let good = ready(at(1, PERIOD));
    let wait = Cycle {
        wait: Err(Fault::Xrun),
        ..good
    };
    let status = Cycle {
        status: Err(Fault::State),
        ..good
    };
    let stale = Cycle {
        status: Ok(at(1, PERIOD - 1)),
        ..good
    };
    let read = Cycle {
        read: Err(Fault::Errno(19)),
        ..good
    };
    let short = Cycle {
        read: Ok(PERIOD - 1),
        ..good
    };
    let full = [Step::Wait, Step::Status, Step::Read(BYTES), Step::Halt];
    let unread = [Step::Wait, Step::Status, Step::Halt];
    fails(vec![wait], halt, Fault::Xrun, &[Step::Wait, Step::Halt]);
    fails(vec![status], halt, Fault::State, &unread);
    fails(vec![stale], halt, Fault::Clock(Error::ShortAvail), &unread);
    fails(vec![read], halt, Fault::Errno(19), &full);
    fails(vec![short], halt, Fault::Short(PERIOD - 1), &full);

    let (mut reader, recorder) = open(vec![good], halt);
    refuses(&mut reader, BYTES - 1, Fault::Buffer);
    assert_eq!(recorder.take(), [Step::Halt]);
    stays_closed(reader, &recorder, Fault::Buffer);
}

#[test]
fn explicit_halt_runs_once_and_ends_reading() {
    for good in [0, 2] {
        let (mut reader, recorder) = open(steady(3), Ok(()));
        for index in 0..good {
            delivers(&mut reader, &recorder, index);
        }
        assert_eq!(reader.halt(), Ok(()));
        assert_eq!(recorder.take(), [Step::Halt]);
        assert_eq!(reader.halt(), Ok(()));
        stays_closed(reader, &recorder, Fault::State);
    }
}

#[test]
fn failed_explicit_halt_is_reported_latched_and_not_retried() {
    for fault in FAULTS {
        let (mut reader, recorder) = open(steady(1), Err(fault));
        assert_eq!(reader.halt(), Err(fault));
        assert_eq!(recorder.take(), [Step::Halt]);
        stays_closed(reader, &recorder, fault);
    }
}

#[test]
fn drop_halts_once_even_when_the_halt_fails() {
    for halt in [Ok(()), Err(Fault::Errno(5))] {
        for good in [0, 1] {
            let (mut reader, recorder) = open(steady(1), halt);
            for index in 0..good {
                delivers(&mut reader, &recorder, index);
            }
            drop(reader);
            assert_eq!(recorder.take(), [Step::Halt]);
        }
    }
}
