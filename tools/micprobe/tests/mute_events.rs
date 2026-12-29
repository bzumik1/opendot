mod common;

use common::{AGE_DRIFT, ROUNDING, at, open_at};
use micprobe::mute::{
    Closed, Event, Gate, MuteReading, Policy, SW_MUTE_DEVICE, SYNTHETIC_LATENCY_MS,
};
use micprobe::mute_events::{
    EVENT_BYTES, EVIOCSCLOCKID, Edge, EventDevice, InputEvent, MAX_EVENTS_PER_POLL, MuteEvents,
    Poll,
};
use micprobe::mute_sensor::{EV_SW, MuteSensor, Opener, Polarity, Status, SwitchDevice};
use micprobe::synth::Rng;
use micprobe::timeline::{Anchor, TimedReading};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;

const MS: u64 = 1_000_000;
const FRAMES_PER_MS: usize = 96;
const LATENCY: usize = SYNTHETIC_LATENCY_MS as usize * FRAMES_PER_MS;
const PRESS: usize = 1_000 * FRAMES_PER_MS;
const CLIENT_EVENTS: usize = 64;
const START: u64 = 10_000 * MS;

#[derive(Default)]
struct Client {
    queue: VecDeque<InputEvent>,
    readable: usize,
}

impl Client {
    fn pass(&mut self, e: InputEvent) {
        self.queue.push_back(e);
        if self.queue.len() == CLIENT_EVENTS {
            self.queue.clear();
            self.queue.push_back(InputEvent {
                kind: 0,
                code: 3,
                value: 0,
                ..e
            });
            self.queue.push_back(e);
            self.readable = 0;
        }
        if (e.kind, e.code) == (0, 0) {
            self.readable = self.queue.len();
        }
    }
}

#[derive(Default)]
struct Kernel {
    state: bool,
    client: Client,
    shared_client: bool,
    gone: bool,
    missing: bool,
    no_switch: bool,
    clock_error: bool,
    state_error: bool,
    short_bitmap: bool,
    tail: Option<Vec<u8>>,
    interrupts: usize,
    reads: usize,
    oversized: bool,
    endless: bool,
    flood_events: usize,
    first_read: Option<usize>,
    press_after_state: Option<u64>,
    mute_key_held: bool,
    mute_key_unreadable: bool,
}

fn event(t: u64, kind: u16, code: u16, value: i32) -> InputEvent {
    InputEvent {
        sec: (t / 1_000_000_000) as i64,
        usec: (t % 1_000_000_000 / 1_000) as i64,
        kind,
        code,
        value,
    }
}

impl Kernel {
    fn packet(&mut self, t: u64, kind: u16, code: u16, value: i32) {
        self.client.pass(event(t, kind, code, value));
        self.client.pass(event(t, 0, 0, 0));
    }

    fn switch(&mut self, t: u64, value: bool) {
        if self.state != value {
            self.state = value;
            self.packet(t, EV_SW as u16, SW_MUTE_DEVICE as u16, i32::from(value));
        }
    }

    fn raw(&mut self, t: u64, value: i32) {
        self.packet(t, EV_SW as u16, SW_MUTE_DEVICE as u16, value);
    }
}

type Shared = Rc<RefCell<Kernel>>;

struct Device(Shared);
struct Node(Shared);

fn bits(n: usize, buf: &mut [u8]) -> usize {
    buf.fill(0);
    buf[n / 8] |= 1 << (n % 8);
    buf.len()
}

impl SwitchDevice for Device {
    fn name(&mut self) -> io::Result<String> {
        Ok("gpio-keys".to_string())
    }
    fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Ok(bits(EV_SW, buf))
    }
    fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let code = if self.0.borrow().no_switch {
            0
        } else {
            SW_MUTE_DEVICE
        };
        Ok(bits(code, buf))
    }
    fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut k = self.0.borrow_mut();
        if k.gone || k.state_error {
            return Err(io::Error::from_raw_os_error(19));
        }
        if k.short_bitmap {
            return Ok(1);
        }
        bits(SW_MUTE_DEVICE, buf);
        if !k.state {
            buf.fill(0);
        }
        if k.shared_client {
            k.client.queue.clear();
            k.client.readable = 0;
        }
        if let Some(t) = k.press_after_state.take() {
            k.switch(t, true);
        }
        Ok(buf.len())
    }
}

impl EventDevice for Device {
    fn require_released_mute_key(&mut self) -> io::Result<()> {
        let k = self.0.borrow();
        if k.mute_key_held || k.mute_key_unreadable {
            return Err(io::Error::other("mute key is held or unavailable"));
        }
        Ok(())
    }
    fn use_monotonic_clock(&mut self) -> io::Result<()> {
        if self.0.borrow().clock_error {
            return Err(io::Error::from_raw_os_error(22));
        }
        Ok(())
    }
    fn read_events(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut k = self.0.borrow_mut();
        k.reads += 1;
        if k.gone {
            return Err(io::Error::from_raw_os_error(19));
        }
        if k.interrupts > 0 {
            k.interrupts -= 1;
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if std::mem::take(&mut k.oversized) {
            return Ok(buf.len() + 1);
        }
        if k.endless {
            let count = (buf.len() / EVENT_BYTES).min(k.first_read.take().unwrap_or(usize::MAX));
            k.flood_events += count;
            let n = count * EVENT_BYTES;
            for c in buf[..n].as_chunks_mut::<EVENT_BYTES>().0 {
                c.copy_from_slice(&event(START, 0, 0, 0).encode());
            }
            return Ok(n);
        }
        let n = k.client.readable.min(buf.len() / EVENT_BYTES);
        if n == 0 {
            return match k.tail.take() {
                Some(t) => {
                    buf[..t.len()].copy_from_slice(&t);
                    Ok(t.len())
                }
                None => Err(io::Error::from(io::ErrorKind::WouldBlock)),
            };
        }
        for c in buf.as_chunks_mut::<EVENT_BYTES>().0.iter_mut().take(n) {
            c.copy_from_slice(&k.client.queue.pop_front().unwrap().encode());
        }
        k.client.readable -= n;
        Ok(n * EVENT_BYTES)
    }
}

impl Opener for Node {
    type Device = Device;
    fn open(&mut self) -> io::Result<Device> {
        let mut k = self.0.borrow_mut();
        if k.missing {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        k.client = Client::default();
        k.gone = false;
        Ok(Device(self.0.clone()))
    }
}

struct Bench {
    kernel: Shared,
    sensor: MuteEvents<Node>,
    now: u64,
}

impl Bench {
    fn new(polarity: Polarity) -> Bench {
        let kernel = Shared::default();
        Bench {
            sensor: MuteEvents::new(Node(kernel.clone()), polarity),
            kernel,
            now: START,
        }
    }

    fn ready() -> Bench {
        let mut b = Bench::new(Polarity::SetMeansMuted);
        assert_eq!(b.poll().status, Status::Verifying);
        assert_eq!(b.poll().status, Status::Ok);
        b
    }

    fn poll(&mut self) -> Poll {
        self.now += 10 * MS;
        let now = self.now;
        self.sensor.poll(|| now)
    }

    fn at(&self, ms: u64) -> u64 {
        self.now + ms * MS
    }

    fn switch(&mut self, ms: u64, value: bool) {
        let t = self.at(ms);
        self.kernel.borrow_mut().switch(t, value);
    }
}

fn kinds(p: &Poll) -> Vec<MuteReading> {
    p.readings.iter().map(|r| r.reading).collect()
}

use MuteReading::{Muted, Unknown, Unmuted};

#[test]
fn requests_and_events_match_the_kernel_layout() {
    assert_eq!(EVIOCSCLOCKID, 0x4004_45a0);
    let e = event(3_000_004_000, 5, 14, 1);
    let b = e.encode();
    assert_eq!(b[..8], 3i64.to_ne_bytes());
    assert_eq!(b[8..16], 4i64.to_ne_bytes());
    assert_eq!(b[16..18], 5u16.to_ne_bytes());
    assert_eq!(b[18..20], 14u16.to_ne_bytes());
    assert_eq!(b[20..], 1i32.to_ne_bytes());
    assert_eq!(InputEvent::decode(&b), e);
    assert_eq!(e.time_ns(), Some(3_000_004_000));
    for (sec, usec) in [(-1, 0), (0, -1), (0, 1_000_000), (i64::MAX, 0)] {
        assert_eq!(InputEvent { sec, usec, ..e }.time_ns(), None);
    }
}

#[test]
fn both_edges_between_two_polls_are_seen_with_their_own_times() {
    let mut b = Bench::ready();
    let (press, release) = (b.at(2), b.at(5));
    b.switch(2, true);
    b.switch(5, false);
    let p = b.poll();
    assert_eq!(
        p.edges,
        [
            Edge {
                raw: true,
                at_ns: press
            },
            Edge {
                raw: false,
                at_ns: release
            }
        ]
    );
    assert_eq!((p.raw, p.status), (Some(false), Status::Changed));
    assert_eq!(
        p.readings,
        [TimedReading {
            reading: Muted,
            taken_ns: press
        }]
    );
    let next = b.poll();
    assert_eq!(kinds(&next), [Unmuted]);
    assert_eq!(next.readings[0].taken_ns, b.now);
}

#[test]
fn an_event_alone_never_reports_unmuted() {
    let mut b = Bench::ready();
    b.switch(1, true);
    assert_eq!(kinds(&b.poll()), [Muted, Muted]);
    assert_eq!(kinds(&b.poll()), [Muted]);
    b.switch(1, false);
    let p = b.poll();
    assert_eq!((kinds(&p), p.status), (vec![], Status::Changed));
    assert_eq!(kinds(&b.poll()), [Unmuted]);
}

#[test]
fn a_press_that_arrives_after_the_state_was_read_is_not_unmuted() {
    let mut b = Bench::ready();
    let t = b.at(10);
    b.kernel.borrow_mut().press_after_state = Some(t);
    let p = b.poll();
    assert_eq!(p.raw, Some(false));
    assert_eq!(p.status, Status::StateMismatch);
    assert_eq!(kinds(&p), [Muted, Unknown]);
    assert_eq!(kinds(&b.poll()), [Muted]);
}

#[test]
fn unverified_polarity_reports_edges_and_never_a_state() {
    let mut b = Bench::new(Polarity::Unverified);
    for k in 0..40 {
        b.switch(3, k % 3 == 0);
        let p = b.poll();
        assert_eq!(kinds(&p), [Unknown]);
        assert_eq!(p.raw, Some(k % 3 == 0));
    }
    b.switch(1, true);
    b.switch(2, false);
    assert!(!b.poll().edges.is_empty());
    let p = b.poll();
    assert_eq!(
        (kinds(&p), p.status),
        (vec![Unknown], Status::PolarityUnverified)
    );
}

#[test]
fn inverted_polarity_maps_edges_and_state() {
    let mut b = Bench::new(Polarity::SetMeansUnmuted);
    b.switch(0, true);
    b.poll();
    assert_eq!(kinds(&b.poll()), [Unmuted]);
    let press = b.at(1);
    b.switch(1, false);
    b.switch(2, true);
    let p = b.poll();
    assert_eq!(
        p.readings,
        [TimedReading {
            reading: Muted,
            taken_ns: press
        }]
    );
}

type Fault = (&'static str, fn(&mut Bench), Status, bool);

fn faults() -> Vec<Fault> {
    vec![
        (
            "oversized event read",
            |b| b.kernel.borrow_mut().oversized = true,
            Status::ReadFailed(io::ErrorKind::InvalidData),
            true,
        ),
        (
            "queue overflow",
            |b| {
                for k in 0..80 {
                    let t = b.at(1) + k * 1_000;
                    b.kernel.borrow_mut().packet(t, 1, 138, (k % 2) as i32);
                }
            },
            Status::EventsLost,
            false,
        ),
        (
            "repeated value",
            |b| {
                let t = b.at(1);
                b.kernel.borrow_mut().raw(t, 0);
            },
            Status::BadSequence,
            false,
        ),
        (
            "impossible value",
            |b| {
                let t = b.at(1);
                b.kernel.borrow_mut().raw(t, 2);
            },
            Status::BadSequence,
            false,
        ),
        (
            "event without a state change",
            |b| {
                let t = b.at(1);
                b.kernel.borrow_mut().raw(t, 1);
            },
            Status::StateMismatch,
            false,
        ),
        (
            "future event",
            |b| {
                let t = b.at(11);
                b.kernel.borrow_mut().raw(t, 1);
                b.kernel.borrow_mut().raw(t, 0);
            },
            Status::BadTimestamp,
            false,
        ),
        (
            "event from before the last poll",
            |b| {
                let t = b.now - 5 * MS;
                b.kernel.borrow_mut().raw(t, 1);
                b.kernel.borrow_mut().raw(t, 0);
            },
            Status::BadTimestamp,
            false,
        ),
        (
            "events out of order",
            |b| {
                let (t1, t2) = (b.at(5), b.at(2));
                b.kernel.borrow_mut().raw(t1, 1);
                b.kernel.borrow_mut().raw(t2, 0);
            },
            Status::BadTimestamp,
            false,
        ),
        (
            "packet without its report",
            |b| {
                let e = event(b.at(1), 5, 14, 0);
                b.kernel.borrow_mut().tail = Some(e.encode().to_vec());
            },
            Status::PartialRead,
            false,
        ),
        (
            "partial event",
            |b| b.kernel.borrow_mut().tail = Some(vec![0; EVENT_BYTES + 7]),
            Status::PartialRead,
            true,
        ),
        (
            "end of file",
            |b| b.kernel.borrow_mut().tail = Some(Vec::new()),
            Status::ReadFailed(io::ErrorKind::UnexpectedEof),
            true,
        ),
        (
            "disconnect",
            |b| b.kernel.borrow_mut().gone = true,
            Status::QueryFailed(io::Error::from_raw_os_error(19).kind()),
            true,
        ),
        (
            "endless interrupts",
            |b| b.kernel.borrow_mut().interrupts = 9,
            Status::ReadFailed(io::ErrorKind::Interrupted),
            true,
        ),
        (
            "clock running backwards",
            |b| b.now -= 15 * MS,
            Status::BadTimestamp,
            false,
        ),
    ]
}

#[test]
fn every_doubt_is_unknown_until_a_clean_poll_verifies_the_state() {
    for (name, inject, status, reopens) in faults() {
        let mut b = Bench::ready();
        inject(&mut b);
        let p = b.poll();
        assert_eq!(p.status, status, "{name}");
        assert_eq!(kinds(&p).last(), Some(&Unknown), "{name}");
        assert!(!kinds(&p).contains(&Unmuted), "{name}");
        if reopens {
            let p = b.poll();
            assert_eq!(
                (kinds(&p), p.status),
                (vec![Unknown], Status::Verifying),
                "{name}"
            );
        }
        let p = b.poll();
        assert_eq!((kinds(&p), p.status), (vec![Unmuted], Status::Ok), "{name}");
        assert_eq!(b.sensor.opens(), 1 + u64::from(reopens), "{name}");
    }
}

#[test]
fn a_flood_is_bounded_and_unknown() {
    let mut b = Bench::ready();
    b.kernel.borrow_mut().endless = true;
    for _ in 0..3 {
        let p = b.poll();
        assert_eq!((kinds(&p), p.status), (vec![Unknown], Status::EventFlood));
    }
    b.kernel.borrow_mut().endless = false;
    assert_eq!(kinds(&b.poll()), [Unmuted]);
    const { assert!(MAX_EVENTS_PER_POLL >= 2 * CLIENT_EVENTS) };
}

#[test]
fn a_short_first_read_does_not_extend_the_flood_budget() {
    for first in 1..=64 {
        let mut b = Bench::ready();
        {
            let mut k = b.kernel.borrow_mut();
            k.endless = true;
            k.first_read = Some(first);
        }
        let mut closed = false;
        let now = b.now + MS;
        let p = b.sensor.poll_guarded(|| now, || closed = true);
        assert!(closed);
        assert_eq!((kinds(&p), p.status), (vec![Unknown], Status::EventFlood));
        assert_eq!(b.kernel.borrow().flood_events, MAX_EVENTS_PER_POLL);
    }
}

#[test]
fn a_press_hidden_by_an_overflow_still_closes() {
    let mut b = Bench::ready();
    b.switch(1, true);
    b.switch(2, false);
    for k in 0..80 {
        let t = b.at(3) + k * 1_000;
        b.kernel.borrow_mut().packet(t, 1, 138, (k % 2) as i32);
    }
    let p = b.poll();
    assert!(p.edges.is_empty());
    assert_eq!((kinds(&p), p.status), (vec![Unknown], Status::EventsLost));
}

#[test]
fn an_input_that_cannot_be_verified_stays_unknown() {
    type Case = (fn(&mut Kernel), Status);
    let cases: [Case; 5] = [
        (
            |k| k.missing = true,
            Status::OpenFailed(io::ErrorKind::NotFound),
        ),
        (|k| k.no_switch = true, Status::NoMuteSwitch),
        (
            |k| k.clock_error = true,
            Status::ClockFailed(io::ErrorKind::InvalidInput),
        ),
        (
            |k| k.state_error = true,
            Status::QueryFailed(io::Error::from_raw_os_error(19).kind()),
        ),
        (|k| k.short_bitmap = true, Status::ShortBitmap),
    ];
    for (inject, status) in cases {
        let mut b = Bench::new(Polarity::SetMeansMuted);
        inject(&mut b.kernel.borrow_mut());
        for _ in 0..3 {
            let p = b.poll();
            assert_eq!((kinds(&p), p.status), (vec![Unknown], status));
        }
        assert_eq!(b.sensor.failures(), 3);
        *b.kernel.borrow_mut() = Kernel::default();
        assert_eq!(b.poll().status, Status::Verifying);
        assert_eq!(kinds(&b.poll()), [Unmuted]);
    }
}

#[test]
fn reading_the_state_on_the_event_client_would_lose_the_press() {
    let mut b = Bench::ready();
    b.kernel.borrow_mut().shared_client = true;
    b.switch(1, true);
    b.switch(2, false);
    let p = b.poll();
    assert_eq!((p.edges.len(), kinds(&p)), (0, vec![Unmuted]));
}

fn ns(frame: usize) -> u64 {
    Anchor::nominal(frame as u64, 96_000).mono_ns
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Poll,
    Events,
}

struct Pulse {
    frames: usize,
    press: usize,
    width: usize,
    press_latency: usize,
    release_latency: usize,
    debounce: usize,
}

impl Pulse {
    fn new(press: usize, width: usize) -> Pulse {
        Pulse {
            frames: press + width + 900 * FRAMES_PER_MS,
            press,
            width,
            press_latency: LATENCY,
            release_latency: 0,
            debounce: 0,
        }
    }

    fn edges(&self) -> Vec<(usize, bool)> {
        let down = self.press + self.press_latency;
        let up = self.press + self.width + self.release_latency;
        if down < up && self.width >= self.debounce {
            vec![(down, true), (up, false)]
        } else {
            Vec::new()
        }
    }
}

struct Outcome {
    open_at_press: bool,
    leaked: usize,
    before: usize,
    after: usize,
}

#[derive(Clone, Copy, Default)]
struct Skew {
    ppm: i64,
    early_ns: u64,
    uncertainty_ns: u64,
}

const EXACT: Skew = Skew {
    ppm: 0,
    early_ns: 0,
    uncertainty_ns: 0,
};

fn simulate(
    source: Source,
    pulse: &Pulse,
    skew: Skew,
    mut next_poll: impl FnMut(usize) -> usize,
    mut disturb: impl FnMut(usize, &mut Kernel, u64),
    mut block: impl FnMut() -> usize,
) -> Outcome {
    let kernel = Shared::default();
    let mut events = MuteEvents::new(Node(kernel.clone()), Polarity::SetMeansMuted);
    let mut state = MuteSensor::new(Node(kernel.clone()), Polarity::SetMeansMuted);
    let mut gate = Gate::new(Policy::synthetic(96_000), vec![0]);
    let time =
        |wall: usize| (ns(wall) as i128 * 1_000_000 / i128::from(1_000_000 + skew.ppm)) as u64;
    let mut edges = VecDeque::from(pulse.edges());
    let (mut poll_at, mut polls) = (0, 0);
    let (mut wall, mut out) = (0, Vec::new());
    while wall < pulse.frames {
        let n = block();
        gate.anchor(Anchor {
            frame: (wall + n) as u64,
            mono_ns: time(wall + n) - skew.early_ns,
            uncertainty_ns: skew.uncertainty_ns,
        });
        while ns(poll_at) <= time(wall + n) {
            let mut k = kernel.borrow_mut();
            while edges.front().is_some_and(|e| e.0 <= poll_at) {
                let (t, value) = edges.pop_front().unwrap();
                k.switch(ns(t), value);
            }
            disturb(polls, &mut k, ns(poll_at));
            drop(k);
            if source == Source::Events {
                for r in events.poll(|| ns(poll_at)).readings {
                    gate.observe(r);
                }
            } else {
                gate.observe(state.read_timed(|| ns(poll_at)));
            }
            polls += 1;
            poll_at += next_poll(polls).max(1);
        }
        let mut b = vec![(0..n).map(|i| (wall + i) as i32 + 1).collect::<Vec<_>>()];
        gate.process(&mut b);
        out.extend(b[0].iter().filter(|&&v| v != 0).map(|&v| v as usize - 1));
        wall += n;
    }
    let captured: Vec<usize> = out
        .iter()
        .map(|&s| (time(s) * 96).div_ceil(1_000_000) as usize)
        .collect();
    let muted = pulse.press..pulse.press + pulse.width;
    Outcome {
        open_at_press: open_at(gate.events(), pulse.press as u64),
        leaked: captured.iter().filter(|s| muted.contains(s)).count(),
        before: captured.iter().filter(|&&s| s < muted.start).count(),
        after: captured.iter().filter(|&&s| s >= muted.end).count(),
    }
}

fn picker(seed: u64) -> impl FnMut(usize) -> usize {
    let mut rng = Rng::new(seed);
    move |n| ((rng.uniform() + 1.0) / 2.0 * n as f64) as usize
}

fn calm(_: usize, _: &mut Kernel, _: u64) {}

#[test]
fn guarantee_no_pulse_with_two_edges_leaks_where_polling_does() {
    let mut below = picker(81);
    let (mut open, mut polling_leaks, mut polling_worst) = (0, 0, 0);
    for case in 0..400 {
        let width = LATENCY + 1 + below(if case % 2 == 0 { 12 } else { 430 } * 96);
        let pulse = Pulse::new(PRESS + below(3_000), width);
        assert_eq!(pulse.edges().len(), 2);
        let (phase, interval) = (below(960), 960 + below(4) * 960);
        let polls = move |k: usize| if k == 1 { phase } else { interval };
        let e = simulate(Source::Events, &pulse, EXACT, polls, calm, || 960);
        assert!(e.open_at_press, "case {case}");
        assert!(e.before > 100 * FRAMES_PER_MS && e.after > 0, "case {case}");
        assert_eq!(e.leaked, 0, "case {case} width {width}");
        open += 1;
        let p = simulate(Source::Poll, &pulse, EXACT, polls, calm, || 960);
        assert!(p.open_at_press);
        polling_leaks += usize::from(p.leaked > 0);
        polling_worst = polling_worst.max(p.leaked);
    }
    assert_eq!(open, 400);
    assert!(polling_leaks > 50, "{polling_leaks}");
    assert!(polling_worst > LATENCY, "{polling_worst} frames");
}

#[test]
fn guarantee_holds_through_jitter_stalls_losses_and_disconnects() {
    let mut below = picker(82);
    let (mut open, mut closed) = (0, 0);
    for case in 0..1_500u64 {
        let latency = below(LATENCY + 1);
        let pulse = Pulse {
            press_latency: latency,
            release_latency: below(LATENCY),
            ..Pulse::new(
                PRESS + below(20_000),
                latency + 1 + below(200 * FRAMES_PER_MS),
            )
        };
        if pulse.edges().is_empty() {
            continue;
        }
        let trouble = case % 5;
        let mut pick = picker(case + 1_000);
        let mut when = picker(case + 9_000);
        let mut size = picker(case + 5_000);
        let run = simulate(
            Source::Events,
            &pulse,
            EXACT,
            |_| match trouble {
                1 if pick(25) == 0 => 960 + pick(200 * FRAMES_PER_MS),
                _ => 1 + pick(30 * FRAMES_PER_MS),
            },
            |_, k, now| {
                if trouble >= 2 && when(60) == 0 {
                    match trouble {
                        2 => (0..80).for_each(|_| k.packet(now, 1, 138, 1)),
                        3 => k.gone = true,
                        _ => k.raw(now, i32::from(!k.state)),
                    }
                }
            },
            || 1 + size(1_900),
        );
        assert_eq!(run.leaked, 0, "case {case}");
        if run.open_at_press && run.before > 0 {
            open += 1;
        } else {
            closed += 1;
        }
    }
    println!("releasing {open}, closed or just opened {closed}");
    assert!(open >= 700, "open {open}, closed {closed}");
    assert!(closed > 0, "the disturbances never closed the gate");
}

#[test]
fn limit_a_pulse_that_gives_no_edge_is_not_seen_by_either_source() {
    for (width_ms, debounce_ms, press_latency_ms, release_latency_ms) in [
        (49, 50, 55, 55),
        (60, 0, 70, 0),
        (70, 0, 70, 0),
        (5, 50, 60, 60),
    ] {
        let pulse = Pulse {
            debounce: debounce_ms * FRAMES_PER_MS,
            press_latency: press_latency_ms * FRAMES_PER_MS,
            release_latency: release_latency_ms * FRAMES_PER_MS,
            ..Pulse::new(PRESS, width_ms * FRAMES_PER_MS)
        };
        assert!(pulse.edges().is_empty());
        for source in [Source::Poll, Source::Events] {
            let o = simulate(source, &pulse, EXACT, |_| 960, calm, || 960);
            assert!(o.open_at_press);
            assert_eq!(o.leaked, pulse.width);
        }
    }
}

fn worst_leak(source: Source, latency: usize, skew: Skew) -> usize {
    let unsure = 2 * (skew.uncertainty_ns as usize * 96 / 1_000_000 + 1);
    let qualifying = unsure * 1_000_000 / (500 - skew.ppm.unsigned_abs() as usize);
    (0..12)
        .map(|phase| {
            let pulse = Pulse {
                press_latency: latency,
                release_latency: latency,
                ..Pulse::new(PRESS + qualifying + 80 * phase, 300 * FRAMES_PER_MS)
            };
            let last_before = pulse.press + pulse.press_latency - 1;
            let mut now = 0;
            let o = simulate(
                source,
                &pulse,
                skew,
                |_| {
                    let step = if now < last_before && now + 960 >= last_before {
                        last_before - now
                    } else if now == last_before {
                        150 * FRAMES_PER_MS
                    } else {
                        960
                    };
                    now += step;
                    step
                },
                calm,
                || 960,
            );
            assert!(o.open_at_press && o.before > 0);
            o.leaked
        })
        .max()
        .unwrap()
}

#[test]
fn limit_a_press_slower_than_assumed_leaks_the_excess() {
    let spare = Policy::synthetic(96_000).switch_latency().unwrap() - LATENCY;
    assert_eq!(spare, 12);
    for source in [Source::Poll, Source::Events] {
        for excess in [0usize, 96, 480, 960, 2_880] {
            let worst = worst_leak(source, LATENCY + excess, EXACT);
            assert!(worst <= excess, "excess {excess} leaked {worst}");
            assert!(
                worst + spare + AGE_DRIFT + 2 * ROUNDING >= excess,
                "excess {excess} leaked {worst}"
            );
        }
    }
}

#[test]
fn drift_within_the_limit_never_leaks_and_beyond_it_never_opens() {
    for ppm in [-480, -100, 100, 480] {
        let skew = Skew { ppm, ..EXACT };
        assert_eq!(worst_leak(Source::Events, LATENCY, skew), 0, "{ppm} ppm");
    }
    for ppm in [-5_000, -1_000, -500, 500, 1_000, 5_000] {
        let skew = Skew { ppm, ..EXACT };
        let o = simulate(
            Source::Events,
            &Pulse::new(PRESS, 300 * FRAMES_PER_MS),
            skew,
            |_| 960,
            calm,
            || 960,
        );
        assert!(!o.open_at_press, "{ppm} ppm");
        assert_eq!(o.leaked + o.before + o.after, 0, "{ppm} ppm");
    }
}

#[test]
fn limit_an_anchor_earlier_than_it_admits_leaks_the_difference() {
    for (early, admitted) in [(0, 0), (1, 1), (2, 2), (1, 0), (3, 0), (3, 1)] {
        let skew = Skew {
            early_ns: early * MS,
            uncertainty_ns: admitted * MS,
            ..EXACT
        };
        let hidden = (early - admitted) as usize * FRAMES_PER_MS;
        let worst = worst_leak(Source::Events, LATENCY, skew);
        assert!(worst <= hidden, "{early} of {admitted} ms: {worst}");
        assert!(worst + 24 >= hidden, "{early} of {admitted} ms: {worst}");
    }
}

#[test]
fn each_doubt_closes_the_gate_until_verification_and_a_full_hold() {
    let on_time = |f: &Fault| f.0 != "clock running backwards";
    for (name, inject, _, _) in faults().into_iter().filter(on_time) {
        let mut b = Bench::ready();
        let mut gate = Gate::new(Policy::synthetic(96_000), vec![0]);
        let base = b.now;
        let frame = |t: u64| ((t - base) / MS) as usize * FRAMES_PER_MS;
        let mut verified = None;
        let mut first_reason = Closed::Unknown;
        for k in 0..110 {
            if k == 50 {
                assert!(gate.is_open(), "{name}");
                inject(&mut b);
            }
            let p = b.poll();
            assert_eq!(frame(b.now), (k as usize + 1) * 960);
            gate.anchor(Anchor::nominal((k + 1) * 960, 96_000));
            if k == 50 && p.readings[0].reading == Muted {
                first_reason = Closed::Muted;
            }
            for r in &p.readings {
                let taken = frame(r.taken_ns).saturating_sub(960);
                gate.observe(at(taken, r.reading));
                if k > 50 && r.reading == Unmuted && verified.is_none() {
                    verified = Some(taken as u64);
                }
            }
            if k == 50 {
                assert!(!gate.is_open(), "{name}");
                assert_eq!(gate.state(), Err(Closed::Unknown), "{name}");
            }
            let mut block = vec![vec![7; 960]];
            gate.process(&mut block);
            if k >= 50 && !gate.is_open() {
                assert!(block[0].iter().all(|&v| v == 0), "{name}");
            }
        }
        let transitions: Vec<_> = gate
            .events()
            .iter()
            .filter(|e| matches!(e, Event::Opened { .. } | Event::Closed { .. }))
            .collect();
        assert_eq!(transitions.len(), 3, "{name}: {transitions:?}");
        assert!(
            matches!(
                transitions[1],
                Event::Closed {
                    frame: 48_000,
                    reason,
                    ..
                } if *reason == first_reason
            ),
            "{name}: {transitions:?}"
        );
        let hold = gate.policy().open_hold as u64;
        assert_eq!(
            *transitions[2],
            Event::Opened {
                frame: verified.unwrap() + hold + ROUNDING as u64
            },
            "{name}"
        );
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux {
    use super::{Device, Kernel, Shared, Unknown, Unmuted, event, kinds};
    use micprobe::evdev::{EvdevPairOpener, Syscalls, linux::Kernel as System};
    use micprobe::mute_events::{EventDevice, MuteEvents};
    use micprobe::mute_sensor::{Opener, Polarity, Status, SwitchDevice};
    use std::io::{self, Read, Write};
    use std::os::unix::net::UnixStream;

    fn status_of(path: &std::path::Path) -> Status {
        let opener = EvdevPairOpener {
            sys: System,
            path: path.into(),
        };
        let mut s = MuteEvents::new(opener, Polarity::SetMeansMuted);
        let p = s.poll(|| System.monotonic_ns().unwrap());
        assert_eq!(kinds(&p), [Unknown]);
        assert_eq!(p.raw, None);
        p.status
    }

    #[test]
    fn inputs_that_are_not_evdev_are_unknown() {
        assert_eq!(
            status_of("/nonexistent/input/event99".as_ref()),
            Status::OpenFailed(io::ErrorKind::NotFound)
        );
        let path = std::env::temp_dir().join(format!("micprobe-events-{}", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        let status = status_of(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(status, Status::OpenFailed(io::ErrorKind::InvalidInput));
        assert_eq!(
            status_of("/dev/null".as_ref()),
            Status::OpenFailed(io::ErrorKind::InvalidInput)
        );
    }

    #[test]
    fn the_clock_is_the_kernel_monotonic_clock() {
        let uptime = || {
            let s = std::fs::read_to_string("/proc/uptime").unwrap();
            s.split(' ').next().unwrap().parse::<f64>().unwrap()
        };
        let (a, up) = (System.monotonic_ns().unwrap(), uptime());
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = System.monotonic_ns().unwrap();
        assert!((5_000_000..5_000_000_000).contains(&(b - a)));
        assert!(a as f64 / 1e9 <= up + 1.0);
    }

    struct Socket {
        switch: Device,
        events: UnixStream,
    }

    impl SwitchDevice for Socket {
        fn name(&mut self) -> io::Result<String> {
            self.switch.name()
        }
        fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.switch.event_types(buf)
        }
        fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.switch.switch_codes(buf)
        }
        fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.switch.cached_switch_state(buf)
        }
    }

    impl EventDevice for Socket {
        fn require_released_mute_key(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn use_monotonic_clock(&mut self) -> io::Result<()> {
            self.events.set_nonblocking(true)
        }
        fn read_events(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.events.read(buf)
        }
    }

    struct Once(Option<Socket>);

    impl Opener for Once {
        type Device = Socket;
        fn open(&mut self) -> io::Result<Socket> {
            self.0
                .take()
                .ok_or(io::Error::from(io::ErrorKind::NotFound))
        }
    }

    #[test]
    fn a_nonblocking_descriptor_is_drained_and_its_end_drops_the_device() {
        let (mut writer, events) = UnixStream::pair().unwrap();
        let switch = Device(Shared::new(Kernel::default().into()));
        let mut s = MuteEvents::new(
            Once(Some(Socket { switch, events })),
            Polarity::SetMeansMuted,
        );
        let now = || System.monotonic_ns().unwrap();
        assert_eq!(s.poll(now).status, Status::Verifying);
        assert_eq!(kinds(&s.poll(now)), [Unmuted]);
        for value in [1, 0] {
            let t = now();
            writer.write_all(&event(t, 5, 14, value).encode()).unwrap();
            writer.write_all(&event(t, 0, 0, 0).encode()).unwrap();
        }
        let p = s.poll(now);
        assert_eq!((p.edges.len(), p.status), (2, Status::Changed));
        assert_eq!(kinds(&s.poll(now)), [Unmuted]);
        drop(writer);
        let p = s.poll(now);
        assert_eq!(p.status, Status::ReadFailed(io::ErrorKind::UnexpectedEof));
        assert_eq!(kinds(&p), [Unknown]);
        assert_eq!(
            s.poll(now).status,
            Status::OpenFailed(io::ErrorKind::NotFound)
        );
    }
}

#[test]
fn guarded_poll_revokes_before_another_device_read() {
    for (case, expected) in [
        ("clear", None),
        ("unrelated", None),
        ("mute-key", Some(1)),
        ("state", Some(0)),
        ("muted", Some(0)),
        ("edge", Some(1)),
        ("dropped", Some(1)),
        ("partial", Some(1)),
    ] {
        let mut b = Bench::ready();
        let now = b.at(10);
        let mut kernel = b.kernel.borrow_mut();
        kernel.reads = 0;
        match case {
            "clear" => {}
            "unrelated" => kernel.packet(now, 1, 115, 1),
            "mute-key" => kernel.packet(now, 1, 113, 1),
            "state" => kernel.state_error = true,
            "muted" => kernel.switch(now, true),
            "edge" => kernel.press_after_state = Some(now),
            "dropped" => kernel.packet(now, 0, 3, 0),
            "partial" => kernel.tail = Some(vec![1]),
            _ => unreachable!(),
        }
        drop(kernel);
        let mut revoked_at = None;
        let mut clocks = 0;
        let poll = b.sensor.poll_guarded(
            || {
                clocks += 1;
                now
            },
            || revoked_at = Some(b.kernel.borrow().reads),
        );
        assert_eq!(revoked_at, expected, "{case}");
        assert_eq!(clocks, 2);
        if expected.is_none() {
            assert_eq!(poll.status, Status::Ok);
            assert_eq!(poll.readings[0].reading, MuteReading::Unmuted);
        }
    }
}

#[test]
fn mute_key_blocks_until_a_switch_and_release_have_both_arrived() {
    for polarity in [Polarity::SetMeansMuted, Polarity::SetMeansUnmuted] {
        let mut b = Bench::new(polarity);
        let unmuted = polarity == Polarity::SetMeansUnmuted;
        b.kernel.borrow_mut().state = unmuted;
        assert_eq!(b.poll().status, Status::Verifying);
        assert_eq!(kinds(&b.poll()), [Unmuted]);
        for (next, repeats) in [(!unmuted, 1), (unmuted, 2)] {
            b.kernel.borrow_mut().packet(b.at(1), 1, 113, 1);
            for _ in 0..6 {
                let p = b.poll();
                assert_eq!(p.status, Status::Changed);
                assert!(p.edges.is_empty());
                assert!(kinds(&p).contains(&Unknown));
                assert!(!kinds(&p).contains(&Unmuted));
            }
            b.switch(5, next);
            let edge = b.poll();
            assert_eq!(edge.edges.len(), 1);
            assert!(!kinds(&edge).contains(&Unmuted));
            for _ in 0..repeats {
                b.kernel.borrow_mut().packet(b.at(1), 1, 113, 2);
                assert!(!kinds(&b.poll()).contains(&Unmuted));
            }
            assert!(!kinds(&b.poll()).contains(&Unmuted));
            b.kernel.borrow_mut().packet(b.at(1), 1, 113, 0);
            assert!(!kinds(&b.poll()).contains(&Unmuted));
            assert_eq!(
                kinds(&b.poll()),
                [if next == unmuted { Unmuted } else { Muted }]
            );
        }
    }
}

#[test]
fn an_unmatched_mute_key_cannot_be_cleared_by_the_cached_switch() {
    for values in [&[1, 0][..], &[1, 1], &[0], &[2], &[3]] {
        let mut b = Bench::ready();
        for &value in values {
            b.kernel.borrow_mut().packet(b.at(1), 1, 113, value);
        }
        for _ in 0..4 {
            let p = b.poll();
            assert_eq!(p.status, Status::BadSequence, "{values:?}");
            assert_eq!(kinds(&p), [Unknown]);
        }
    }
}

#[test]
fn an_invalid_switch_edge_does_not_complete_a_mute_press() {
    let mut b = Bench::ready();
    b.kernel.borrow_mut().packet(b.at(1), 1, 113, 1);
    assert_eq!(b.poll().status, Status::Changed);
    b.kernel.borrow_mut().raw(b.at(2), 0);
    b.kernel.borrow_mut().packet(b.at(3), 1, 113, 0);
    assert_eq!(b.poll().status, Status::BadSequence);
    let next = b.poll();
    assert_eq!(next.status, Status::BadSequence);
    assert_eq!(kinds(&next), [Unknown]);
}

#[test]
fn a_complete_mute_cycle_in_one_read_still_needs_a_clean_poll() {
    let mut b = Bench::ready();
    for (ms, raw) in [(1, true), (5, false)] {
        b.kernel.borrow_mut().packet(b.at(ms), 1, 113, 1);
        b.switch(ms + 1, raw);
        b.kernel.borrow_mut().packet(b.at(ms + 2), 1, 113, 0);
    }
    let p = b.poll();
    assert_eq!(p.status, Status::Changed);
    assert_eq!(kinds(&p), [Muted, Unknown]);
    assert_eq!(kinds(&b.poll()), [Unmuted]);
}

fn overflow(b: &mut Bench) {
    for i in 0..80 {
        b.kernel
            .borrow_mut()
            .packet(b.at(3) + i * 1_000, 1, 138, (i % 2) as i32);
    }
    assert!(
        b.kernel
            .borrow()
            .client
            .queue
            .iter()
            .all(|e| (e.kind, e.code) != (1, 113))
    );
    let p = b.poll();
    assert!(p.edges.is_empty());
    assert_eq!((kinds(&p), p.status), (vec![Unknown], Status::EventsLost));
}

#[test]
fn an_overflow_hiding_a_held_mute_key_is_permanently_unknown() {
    for unreadable in [false, true] {
        let mut b = Bench::ready();
        if unreadable {
            b.kernel.borrow_mut().mute_key_unreadable = true;
        } else {
            let mut k = b.kernel.borrow_mut();
            k.packet(b.at(1), 1, 113, 1);
            k.mute_key_held = true;
        }
        overflow(&mut b);
        b.kernel.borrow_mut().mute_key_held = false;
        b.kernel.borrow_mut().mute_key_unreadable = false;
        for _ in 0..4 {
            let p = b.poll();
            assert_eq!((kinds(&p), p.status), (vec![Unknown], Status::BadSequence));
        }
        assert_eq!(b.sensor.opens(), 1);
        b.kernel.borrow_mut().gone = true;
        assert!(matches!(b.poll().status, Status::QueryFailed(_)));
        assert_eq!(b.poll().status, Status::Verifying);
        assert_eq!(b.sensor.opens(), 2);
        let p = b.poll();
        assert_eq!((kinds(&p), p.status), (vec![Unknown], Status::BadSequence));
    }
}

#[test]
fn an_overflow_with_a_released_mute_key_recovers() {
    let mut b = Bench::ready();
    overflow(&mut b);
    let p = b.poll();
    assert_eq!((kinds(&p), p.status), (vec![Unmuted], Status::Ok));
    assert_eq!(b.sensor.opens(), 1);
}
