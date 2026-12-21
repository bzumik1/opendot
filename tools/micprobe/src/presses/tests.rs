use super::PressGate;
use crate::{Failure, Guard, PRESS_INTERVAL_MS, PRESS_SAMPLES, event_series};
use micprobe::mute::{MuteReading, SW_MUTE_DEVICE};
use micprobe::mute_events::{EVENT_BYTES, Edge, EventDevice, InputEvent, MuteEvents, Poll};
use micprobe::mute_sensor::{EV_SW, Opener, Polarity, Status, SwitchDevice};
use micprobe::timeline::TimedReading;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::rc::Rc;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const KEY_MUTE: u16 = 113;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const CLOCK_START_NS: u64 = 5_000_000_000;
const CLOCK_STEP_NS: u64 = 1_000_000;
const FUTURE_NS: u64 = 10_000_000_000;
const SAMPLES: u32 = 30;

#[derive(Clone, Copy)]
enum Act {
    Down,
    Repeat,
    Up,
    Switch(bool),
    Dropped,
    CacheFlip,
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Whole,
    RepeatsBeforeSwitch,
    SplitAfterDown,
    SplitAfterSwitch,
}

const SHAPES: [Shape; 4] = [
    Shape::Whole,
    Shape::RepeatsBeforeSwitch,
    Shape::SplitAfterDown,
    Shape::SplitAfterSwitch,
];

fn event(at_ns: u64, kind: u16, code: u16, value: i32) -> InputEvent {
    InputEvent {
        sec: (at_ns / 1_000_000_000) as i64,
        usec: (at_ns % 1_000_000_000 / 1_000) as i64,
        kind,
        code,
        value,
    }
}

struct Rig {
    script: BTreeMap<usize, Vec<Act>>,
    late: BTreeMap<usize, Vec<Act>>,
    waiting: Vec<Act>,
    queue: VecDeque<InputEvent>,
    future: Option<usize>,
    query_fault: Option<usize>,
    name: &'static str,
    state: bool,
    clock: Rc<Cell<u64>>,
    queries: usize,
}

impl Rig {
    fn apply(&mut self, acts: &[Act], skew_ns: u64) {
        for (i, act) in acts.iter().enumerate() {
            let at_ns = self.clock.get() + skew_ns + i as u64 * 1_000;
            let (kind, code, value) = match *act {
                Act::Down => (EV_KEY, KEY_MUTE, 1),
                Act::Repeat => (EV_KEY, KEY_MUTE, 2),
                Act::Up => (EV_KEY, KEY_MUTE, 0),
                Act::Switch(raw) => {
                    self.state = raw;
                    (EV_SW as u16, SW_MUTE_DEVICE as u16, i32::from(raw))
                }
                Act::Dropped => (EV_SYN, SYN_DROPPED, 0),
                Act::CacheFlip => {
                    self.state = !self.state;
                    continue;
                }
            };
            self.queue.push_back(event(at_ns, kind, code, value));
            self.queue.push_back(event(at_ns, EV_SYN, SYN_REPORT, 0));
        }
    }
}

struct Device(Rc<RefCell<Rig>>);
struct Node(Rc<RefCell<Rig>>);

impl SwitchDevice for Device {
    fn name(&mut self) -> io::Result<String> {
        Ok(self.0.borrow().name.to_string())
    }

    fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf[EV_SW / 8] |= 1 << (EV_SW % 8);
        Ok(buf.len())
    }

    fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf[SW_MUTE_DEVICE / 8] |= 1 << (SW_MUTE_DEVICE % 8);
        Ok(buf.len())
    }

    fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut rig = self.0.borrow_mut();
        let sample = rig.queries;
        rig.queries += 1;
        if rig.query_fault == Some(sample) {
            return Err(io::Error::from_raw_os_error(19));
        }
        let skew_ns = if rig.future == Some(sample) {
            FUTURE_NS
        } else {
            0
        };
        if let Some(acts) = rig.script.remove(&sample) {
            rig.apply(&acts, skew_ns);
        }
        rig.waiting = rig.late.remove(&sample).unwrap_or_default();
        if rig.state {
            buf[SW_MUTE_DEVICE / 8] |= 1 << (SW_MUTE_DEVICE % 8);
        }
        Ok(buf.len())
    }
}

impl EventDevice for Device {
    fn use_monotonic_clock(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn require_released_mute_key(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn read_events(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut rig = self.0.borrow_mut();
        let waiting = std::mem::take(&mut rig.waiting);
        rig.apply(&waiting, 0);
        let mut n = 0;
        while n + EVENT_BYTES <= buf.len() {
            let Some(e) = rig.queue.pop_front() else {
                break;
            };
            buf[n..n + EVENT_BYTES].copy_from_slice(&e.encode());
            n += EVENT_BYTES;
        }
        if n == 0 {
            Err(io::ErrorKind::WouldBlock.into())
        } else {
            Ok(n)
        }
    }
}

impl Opener for Node {
    type Device = Device;

    fn open(&mut self) -> io::Result<Device> {
        Ok(Device(self.0.clone()))
    }
}

struct Outcome {
    result: Result<(), Failure>,
    queries: usize,
    opens: u64,
}

impl Outcome {
    fn passed(&self) -> bool {
        self.result.is_ok()
    }

    fn rejected(&self) -> bool {
        matches!(self.result, Err(Failure::Diagnostic))
    }

    fn rejected_after(&self, queries: usize) -> bool {
        self.rejected() && self.queries == queries && self.opens == 1
    }
}

struct Bench {
    rig: Rc<RefCell<Rig>>,
}

impl Bench {
    fn new(initial: bool) -> Bench {
        Bench {
            rig: Rc::new(RefCell::new(Rig {
                script: BTreeMap::new(),
                late: BTreeMap::new(),
                waiting: Vec::new(),
                queue: VecDeque::new(),
                future: None,
                query_fault: None,
                name: "gpio-keys",
                state: initial,
                clock: Rc::new(Cell::new(CLOCK_START_NS)),
                queries: 0,
            })),
        }
    }

    fn at(&self, sample: usize, acts: &[Act]) -> &Bench {
        self.rig
            .borrow_mut()
            .script
            .entry(sample)
            .or_default()
            .extend_from_slice(acts);
        self
    }

    fn late(&self, sample: usize, acts: &[Act]) -> &Bench {
        self.rig
            .borrow_mut()
            .late
            .entry(sample)
            .or_default()
            .extend_from_slice(acts);
        self
    }

    fn tap(&self, sample: usize, level: bool, shape: Shape, repeats: usize) -> &Bench {
        let flip = Act::Switch(!level);
        let held = vec![Act::Repeat; repeats];
        let polls = match shape {
            Shape::Whole => vec![[vec![Act::Down, flip], held, vec![Act::Up]].concat()],
            Shape::RepeatsBeforeSwitch => {
                vec![[vec![Act::Down], held, vec![flip, Act::Up]].concat()]
            }
            Shape::SplitAfterDown => {
                vec![vec![Act::Down], [vec![flip], held].concat(), vec![Act::Up]]
            }
            Shape::SplitAfterSwitch => vec![vec![Act::Down, flip], held, vec![Act::Up]],
        };
        for (i, acts) in polls.iter().enumerate() {
            self.at(sample + i, acts);
        }
        self
    }

    fn clock(&self) -> impl FnMut() -> io::Result<u64> {
        let clock = self.rig.borrow().clock.clone();
        move || {
            clock.set(clock.get() + CLOCK_STEP_NS);
            Ok(clock.get())
        }
    }

    fn run(&self, samples: u32, guard: Guard) -> Outcome {
        self.run_with(samples, guard, self.clock())
    }

    fn run_with(
        &self,
        samples: u32,
        guard: Guard,
        clock: impl FnMut() -> io::Result<u64>,
    ) -> Outcome {
        let mut sensor = MuteEvents::new(Node(self.rig.clone()), Polarity::Unverified);
        let result = event_series(&mut sensor, samples, 0, guard, clock);
        Outcome {
            result,
            queries: self.rig.borrow().queries,
            opens: sensor.opens(),
        }
    }
}

fn two_taps(initial: bool, shape: Shape, repeats: usize) -> Bench {
    let bench = Bench::new(initial);
    bench
        .tap(6, initial, shape, repeats)
        .tap(15, !initial, shape, repeats);
    bench
}

#[test]
fn the_fixed_schedule_is_three_hundred_samples_every_hundred_milliseconds() {
    assert_eq!((PRESS_SAMPLES, PRESS_INTERVAL_MS), (300, 100));
}

#[test]
fn two_separated_taps_pass_in_every_shape_level_and_repeat_count() {
    for initial in [false, true] {
        for shape in SHAPES {
            for repeats in 0..=2 {
                let out = two_taps(initial, shape, repeats).run(SAMPLES, Guard::presses());
                assert!(out.passed(), "{initial} {shape:?} {repeats}");
                assert_eq!((out.queries, out.opens), (SAMPLES as usize, 1));
            }
        }
    }
}

#[test]
fn the_full_schedule_passes_with_taps_far_apart() {
    for initial in [false, true] {
        let bench = Bench::new(initial);
        bench
            .tap(50, initial, Shape::SplitAfterDown, 2)
            .tap(220, !initial, Shape::Whole, 1);
        let out = bench.run(PRESS_SAMPLES, Guard::presses());
        assert!(out.passed());
        assert_eq!((out.queries, out.opens), (PRESS_SAMPLES as usize, 1));
    }
}

#[test]
fn the_unguarded_series_still_accepts_key_activity() {
    let out = two_taps(false, Shape::SplitAfterDown, 1).run(SAMPLES, Guard::Off);
    assert!(out.passed());
    assert_eq!((out.queries, out.opens), (SAMPLES as usize, 1));
}

#[test]
fn an_unguarded_clock_failure_is_still_a_usage_error() {
    let bench = Bench::new(false);
    let out = bench.run_with(5, Guard::Off, || Err(io::ErrorKind::Other.into()));
    assert!(matches!(out.result, Err(Failure::Usage(_))));
}

#[test]
fn events_once_still_rejects_the_first_key_activity() {
    let out = two_taps(false, Shape::Whole, 0).run(SAMPLES, Guard::once());
    assert!(out.rejected_after(7));
}

#[test]
fn events_once_still_passes_a_quiet_series() {
    let out = Bench::new(true).run(10, Guard::once());
    assert!(out.passed());
    assert_eq!((out.queries, out.opens), (10, 1));
}

#[test]
fn a_quiet_series_has_no_taps() {
    for initial in [false, true] {
        let out = Bench::new(initial).run(10, Guard::presses());
        assert!(out.rejected_after(10));
    }
}

#[test]
fn one_tap_is_not_enough() {
    let out = Bench::new(false)
        .tap(6, false, Shape::Whole, 0)
        .run(20, Guard::presses());
    assert!(out.rejected_after(20));
}

#[test]
fn a_third_tap_is_rejected_when_it_starts() {
    let bench = Bench::new(false);
    bench
        .tap(6, false, Shape::Whole, 0)
        .tap(12, true, Shape::Whole, 0)
        .tap(18, false, Shape::Whole, 0);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(19));
}

#[test]
fn five_stable_initial_samples_are_required() {
    let out = Bench::new(false)
        .tap(5, false, Shape::Whole, 0)
        .tap(12, true, Shape::Whole, 0)
        .run(SAMPLES, Guard::presses());
    assert!(out.passed());
    let out = Bench::new(false)
        .tap(4, false, Shape::Whole, 0)
        .tap(12, true, Shape::Whole, 0)
        .run(SAMPLES, Guard::presses());
    assert!(out.rejected_after(5));
}

#[test]
fn three_stable_samples_are_required_after_the_second_tap() {
    let out = Bench::new(false)
        .tap(6, false, Shape::Whole, 0)
        .tap(26, true, Shape::Whole, 0)
        .run(SAMPLES, Guard::presses());
    assert!(out.passed());
    let out = Bench::new(false)
        .tap(6, false, Shape::Whole, 0)
        .tap(27, true, Shape::Whole, 0)
        .run(SAMPLES, Guard::presses());
    assert!(out.rejected_after(SAMPLES as usize));
    let out = Bench::new(false)
        .tap(6, false, Shape::Whole, 0)
        .tap(28, true, Shape::SplitAfterDown, 0)
        .run(SAMPLES, Guard::presses());
    assert!(out.rejected_after(SAMPLES as usize));
}

#[test]
fn a_release_before_the_switch_is_rejected_at_once() {
    let held = [Act::Down, Act::Repeat];
    for (first, second, queries) in [
        (&[Act::Down, Act::Up][..], &[][..], 7),
        (&[Act::Down][..], &[Act::Up][..], 8),
        (&held[..], &[Act::Up][..], 8),
    ] {
        let bench = Bench::new(false);
        bench.at(6, first).at(7, second);
        assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(queries));
    }
}

#[test]
fn a_tap_without_a_switch_edge_is_rejected_at_once() {
    let bench = Bench::new(false);
    bench.at(6, &[Act::Down, Act::CacheFlip]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(7));
    let bench = Bench::new(true);
    bench.at(6, &[Act::Down]).at(7, &[Act::CacheFlip, Act::Up]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(8));
}

#[test]
fn a_duplicate_edge_is_rejected_at_once() {
    for level in [false, true] {
        for (first, second, queries) in [
            (
                vec![Act::Down, Act::Switch(!level), Act::Switch(level), Act::Up],
                vec![],
                7,
            ),
            (
                vec![Act::Down, Act::Switch(!level), Act::Switch(!level), Act::Up],
                vec![],
                7,
            ),
            (
                vec![Act::Down, Act::Switch(!level)],
                vec![Act::Switch(level)],
                8,
            ),
            (
                vec![Act::Down, Act::Switch(!level)],
                vec![Act::Switch(!level)],
                8,
            ),
        ] {
            let bench = Bench::new(level);
            bench.at(6, &first).at(7, &second);
            assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(queries));
        }
    }
}

#[test]
fn a_second_edge_inside_the_first_run_is_rejected() {
    let bench = Bench::new(false);
    bench
        .at(6, &[Act::Down])
        .at(7, &[Act::Switch(true)])
        .at(8, &[Act::Up, Act::Down])
        .at(9, &[Act::Switch(false), Act::Up]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(10));
}

#[test]
fn a_switch_edge_without_the_key_is_rejected_at_once() {
    let bench = Bench::new(false);
    bench.at(6, &[Act::Switch(true)]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(7));
    let bench = Bench::new(false);
    bench
        .tap(6, false, Shape::Whole, 0)
        .at(12, &[Act::Switch(false)]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(13));
}

#[test]
fn a_tap_held_at_the_end_fails_after_the_last_poll() {
    let bench = Bench::new(false);
    bench.at(6, &[Act::Down, Act::Switch(true)]);
    assert!(
        bench
            .run(SAMPLES, Guard::presses())
            .rejected_after(SAMPLES as usize)
    );
    let bench = Bench::new(false);
    bench
        .tap(6, false, Shape::Whole, 0)
        .at(15, &[Act::Down, Act::Switch(false), Act::Repeat]);
    assert!(
        bench
            .run(SAMPLES, Guard::presses())
            .rejected_after(SAMPLES as usize)
    );
}

#[test]
fn lost_events_are_rejected_at_once() {
    let bench = Bench::new(false);
    bench.at(6, &[Act::Dropped]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(7));
    let bench = Bench::new(false);
    bench.tap(6, false, Shape::Whole, 0).at(12, &[Act::Dropped]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(13));
    let bench = Bench::new(false);
    bench
        .at(6, &[Act::Down])
        .at(7, &[Act::Dropped, Act::Switch(true), Act::Up]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(8));
}

#[test]
fn a_clock_that_runs_backwards_is_rejected_at_once() {
    for back in [11, 12] {
        let bench = two_taps(false, Shape::Whole, 0);
        let mut inner = bench.clock();
        let mut calls = 0;
        let out = bench.run_with(SAMPLES, Guard::presses(), || {
            calls += 1;
            let now = inner()?;
            Ok(if calls == back {
                now - 3 * CLOCK_STEP_NS
            } else {
                now
            })
        });
        assert!(out.rejected_after(6), "{back}");
    }
}

#[test]
fn a_failed_clock_read_cannot_open_or_continue_the_input() {
    for fail in 1..=8 {
        let bench = two_taps(false, Shape::Whole, 0);
        let mut inner = bench.clock();
        let mut calls = 0;
        let out = bench.run_with(SAMPLES, Guard::presses(), || {
            calls += 1;
            if calls == fail {
                Err(io::ErrorKind::Other.into())
            } else {
                inner()
            }
        });
        assert!(out.rejected(), "{fail}");
        assert_eq!(calls, fail);
        assert_eq!(out.opens, u64::from(fail != 1));
    }
}

#[test]
fn an_event_from_the_future_is_rejected_at_once() {
    let bench = Bench::new(false);
    bench.tap(6, false, Shape::Whole, 0);
    bench.rig.borrow_mut().future = Some(6);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(7));
}

#[test]
fn a_state_that_disagrees_with_the_edge_is_rejected_at_once() {
    for level in [false, true] {
        let bench = Bench::new(level);
        bench.at(6, &[Act::Down]).late(6, &[Act::Switch(!level)]);
        assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(7));
    }
}

#[test]
fn a_failed_query_stops_before_another_poll_and_never_reopens() {
    for fault in [0, 1, 6, 7, 12, 20] {
        let bench = two_taps(false, Shape::SplitAfterDown, 1);
        bench.rig.borrow_mut().query_fault = Some(fault);
        let out = bench.run(SAMPLES, Guard::presses());
        assert!(out.rejected_after(fault + 1), "{fault}");
    }
}

#[test]
fn another_input_is_rejected_at_once() {
    let bench = two_taps(false, Shape::Whole, 0);
    bench.rig.borrow_mut().name = "other";
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(1));
}

#[test]
fn the_initial_poll_must_show_no_edge_and_leave_the_key_released() {
    let bench = two_taps(false, Shape::Whole, 0);
    bench.at(0, &[Act::Switch(true)]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(1));
    let bench = two_taps(false, Shape::Whole, 0);
    bench.at(0, &[Act::Down]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(2));
}

fn poll(status: Status, edges: &[bool], raw: bool) -> Poll {
    Poll {
        readings: vec![TimedReading {
            reading: MuteReading::Unknown,
            taken_ns: 0,
        }],
        edges: edges.iter().map(|&raw| Edge { raw, at_ns: 0 }).collect(),
        raw: Some(raw),
        status,
    }
}

fn stable_start(gate: &mut PressGate) {
    assert!(gate.accepts(1, Some("gpio-keys"), &poll(Status::Verifying, &[], false)));
    for _ in 0..4 {
        assert!(gate.accepts(
            1,
            Some("gpio-keys"),
            &poll(Status::PolarityUnverified, &[], false)
        ));
    }
}

#[test]
fn a_run_that_ends_without_an_edge_is_rejected() {
    let mut gate = PressGate::default();
    stable_start(&mut gate);
    assert!(gate.accepts(1, Some("gpio-keys"), &poll(Status::Changed, &[], false)));
    assert!(!gate.accepts(
        1,
        Some("gpio-keys"),
        &poll(Status::PolarityUnverified, &[], false)
    ));
}

#[test]
fn an_edge_outside_a_changed_poll_or_against_the_level_is_rejected() {
    let mut gate = PressGate::default();
    stable_start(&mut gate);
    assert!(!gate.accepts(
        1,
        Some("gpio-keys"),
        &poll(Status::PolarityUnverified, &[true], true)
    ));
    let mut gate = PressGate::default();
    stable_start(&mut gate);
    assert!(!gate.accepts(
        1,
        Some("gpio-keys"),
        &poll(Status::Changed, &[false], false)
    ));
    let mut gate = PressGate::default();
    stable_start(&mut gate);
    assert!(!gate.accepts(1, Some("gpio-keys"), &poll(Status::Changed, &[true], false)));
    let mut gate = PressGate::default();
    stable_start(&mut gate);
    assert!(!gate.accepts(
        1,
        Some("gpio-keys"),
        &poll(Status::Changed, &[true, false], false)
    ));
}

#[test]
fn any_reading_but_unknown_or_any_second_open_is_rejected() {
    let mut gate = PressGate::default();
    let mut verifying = poll(Status::Verifying, &[], false);
    verifying.readings[0].reading = MuteReading::Muted;
    assert!(!gate.accepts(1, Some("gpio-keys"), &verifying));
    let mut gate = PressGate::default();
    assert!(!gate.accepts(2, Some("gpio-keys"), &poll(Status::Verifying, &[], false)));
    let mut gate = PressGate::default();
    let mut missing = poll(Status::Verifying, &[], false);
    missing.raw = None;
    assert!(!gate.accepts(1, Some("gpio-keys"), &missing));
}

fn timed(reading: MuteReading) -> TimedReading {
    TimedReading {
        reading,
        taken_ns: 0,
    }
}

fn wrong_readings() -> Vec<Vec<TimedReading>> {
    vec![
        vec![],
        vec![timed(MuteReading::Unknown), timed(MuteReading::Unknown)],
        vec![timed(MuteReading::Unknown), timed(MuteReading::Muted)],
        vec![timed(MuteReading::Muted), timed(MuteReading::Unknown)],
        vec![timed(MuteReading::Unmuted)],
        vec![timed(MuteReading::Muted)],
    ]
}

#[test]
fn exactly_one_unknown_reading_is_required_in_every_poll() {
    for readings in wrong_readings() {
        let mut first = poll(Status::Verifying, &[], false);
        first.readings = readings.clone();
        assert!(!PressGate::default().accepts(1, Some("gpio-keys"), &first));
        let mut gate = PressGate::default();
        stable_start(&mut gate);
        let mut stable = poll(Status::PolarityUnverified, &[], false);
        stable.readings = readings.clone();
        assert!(!gate.accepts(1, Some("gpio-keys"), &stable));
        let mut gate = PressGate::default();
        stable_start(&mut gate);
        let mut changed = poll(Status::Changed, &[true], true);
        changed.readings = readings;
        assert!(!gate.accepts(1, Some("gpio-keys"), &changed));
    }
}

#[test]
fn a_status_other_than_verifying_unverified_or_changed_is_rejected() {
    for status in [
        Status::Ok,
        Status::Verifying,
        Status::EventsLost,
        Status::BadSequence,
        Status::BadTimestamp,
        Status::StateMismatch,
        Status::PartialRead,
        Status::EventFlood,
    ] {
        let mut gate = PressGate::default();
        stable_start(&mut gate);
        assert!(!gate.accepts(1, Some("gpio-keys"), &poll(status, &[], false)));
    }
}

#[test]
fn completion_needs_two_taps_a_stable_tail_and_the_initial_level() {
    let mut gate = PressGate::default();
    stable_start(&mut gate);
    assert!(!gate.complete());
    let steps = [
        (Status::Changed, vec![true], true),
        (Status::PolarityUnverified, vec![], true),
        (Status::Changed, vec![false], false),
        (Status::PolarityUnverified, vec![], false),
        (Status::PolarityUnverified, vec![], false),
    ];
    for (status, edges, raw) in &steps {
        assert!(!gate.complete());
        assert!(gate.accepts(1, Some("gpio-keys"), &poll(*status, edges, *raw)));
    }
    assert!(!gate.complete());
    assert!(gate.accepts(
        1,
        Some("gpio-keys"),
        &poll(Status::PolarityUnverified, &[], false)
    ));
    assert!(gate.complete());
}

#[test]
fn a_switch_pulse_without_the_key_is_rejected_at_once() {
    let bench = Bench::new(false);
    bench.at(6, &[Act::Switch(true), Act::Switch(false)]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(7));
}

#[test]
fn a_third_key_press_is_rejected_when_it_starts_even_without_a_switch() {
    let bench = Bench::new(false);
    bench
        .tap(6, false, Shape::Whole, 0)
        .tap(12, true, Shape::Whole, 0)
        .at(20, &[Act::Down]);
    assert!(bench.run(SAMPLES, Guard::presses()).rejected_after(21));
}

#[test]
fn the_first_poll_must_be_verifying() {
    for status in [Status::PolarityUnverified, Status::Changed, Status::Ok] {
        let mut gate = PressGate::default();
        assert!(!gate.accepts(1, Some("gpio-keys"), &poll(status, &[], false)));
    }
}

#[test]
fn a_level_that_moves_without_an_edge_is_rejected() {
    for status in [Status::PolarityUnverified, Status::Changed] {
        let mut gate = PressGate::default();
        stable_start(&mut gate);
        assert!(!gate.accepts(1, Some("gpio-keys"), &poll(status, &[], true)));
    }
}

#[test]
fn key_activity_after_the_second_tap_is_rejected_even_without_an_edge() {
    let mut gate = PressGate::default();
    stable_start(&mut gate);
    for (status, edges, raw) in [
        (Status::Changed, vec![true], true),
        (Status::PolarityUnverified, vec![], true),
        (Status::Changed, vec![false], false),
        (Status::PolarityUnverified, vec![], false),
    ] {
        assert!(gate.accepts(1, Some("gpio-keys"), &poll(status, &edges, raw)));
    }
    assert!(!gate.accepts(1, Some("gpio-keys"), &poll(Status::Changed, &[], false)));
}
