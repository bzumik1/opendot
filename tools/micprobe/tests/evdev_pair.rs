mod common;

use common::open_at;
use micprobe::cpld_sysfs::EventNode;
use micprobe::evdev::{
    BoundPairOpener, CLOCK_MONOTONIC, EvdevPair, EvdevPairOpener, Node, O_NONBLOCK, Syscalls,
    is_event_device, request_bytes,
};
use micprobe::frame::{FULL_SCALE, Layout, Sku};
use micprobe::mute::{Closed, Event, Evidence, MuteReading, Policy};
use micprobe::mute_events::{EVENT_BYTES, EVIOCSCLOCKID, InputEvent, MuteEvents, Poll};
use micprobe::mute_sensor::{Opener, Polarity, ReadingQueue, Status};
use micprobe::split::Pipeline;
use micprobe::timeline::{Anchor, TimedReading};
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::collections::VecDeque;
use std::io;
use std::num::NonZeroU32;
use std::path::Path;
use std::rc::Rc;

const MS: u64 = 1_000_000;
const FRAMES_PER_MS: usize = 96;
const BLOCK: usize = 960;
const START: u64 = 50_000 * MS;
const REALTIME_AHEAD: u64 = 1_700_000_000_000 * MS;
const CLIENT_EVENTS: usize = 64;
const PATH: &str = "/dev/input/event3";
const EINVAL: i32 = 22;
const EAGAIN: i32 = 11;
const ENODEV: i32 = 19;
const ENXIO: i32 = 6;

#[derive(Clone, Debug, PartialEq)]
enum Call {
    Open(i32),
    Clock(usize),
    Keys(usize),
    State(usize),
    Read(usize),
}

#[derive(Clone)]
struct Input {
    rdev: u64,
    name: &'static str,
    phys: &'static str,
    id: [u8; 8],
}

const GPIO_KEYS: Input = Input {
    rdev: 0x0d43,
    name: "gpio-keys",
    phys: "gpio-keys/input0",
    id: [0x19, 0, 1, 0, 1, 0, 0, 1],
};

#[derive(Default)]
struct Client {
    queue: VecDeque<InputEvent>,
    readable: usize,
    monotonic: bool,
    nonblocking: bool,
    gone: bool,
    closed: bool,
    input: Option<Input>,
}

impl Client {
    fn pass(&mut self, t: u64, kind: u16, code: u16, value: i32) {
        let t = if self.monotonic {
            t
        } else {
            t + REALTIME_AHEAD
        };
        let e = |kind, code, value| InputEvent {
            sec: (t / 1_000_000_000) as i64,
            usec: (t % 1_000_000_000 / 1_000) as i64,
            kind,
            code,
            value,
        };
        if self.queue.len() == CLIENT_EVENTS {
            self.queue.clear();
            self.queue.push_back(e(0, 3, 0));
            self.readable = 0;
        }
        self.queue.push_back(e(kind, code, value));
        if (kind, code) == (0, 0) {
            self.readable = self.queue.len();
        }
    }
}

#[derive(Clone, Copy)]
struct SwitchPath {
    cpld_ns: u64,
    keys_ns: u64,
    bus_ns: u64,
}

struct Machine {
    now: u64,
    line: bool,
    cached: bool,
    key: Option<u16>,
    key_bytes: usize,
    moves: VecDeque<(u64, bool)>,
    path: SwitchPath,
    cpld_due: Option<u64>,
    keys_due: Option<u64>,
    lose_cpld_status: bool,
    lose_line_read: bool,
    after_state_ns: u64,
    ignore_clock: bool,
    refuse_clock: bool,
    inputs: Vec<Input>,
    opens: usize,
    clients: Vec<Client>,
    calls: Vec<Call>,
}

impl Machine {
    fn step(&mut self, t: u64) {
        if self.cpld_due == Some(t) {
            self.cpld_due = None;
            if !std::mem::take(&mut self.lose_cpld_status) {
                self.keys_due = Some(t + self.path.keys_ns + self.path.bus_ns);
            }
        } else if self.keys_due == Some(t) {
            self.keys_due = None;
            if !std::mem::take(&mut self.lose_line_read) && self.line != self.cached {
                self.cached = self.line;
                for c in self.clients.iter_mut().filter(|c| !c.gone) {
                    c.pass(t, 5, 14, i32::from(self.line));
                    c.pass(t, 0, 0, 0);
                }
            }
        } else if let Some((_, line)) = self.moves.pop_front() {
            self.line = line;
            self.cpld_due = Some(t + self.path.cpld_ns);
        }
    }

    fn advance(&mut self, to: u64) {
        while let Some(t) = [
            self.cpld_due,
            self.keys_due,
            self.moves.front().map(|m| m.0),
        ]
        .into_iter()
        .flatten()
        .min()
        .filter(|&t| t <= to)
        {
            self.step(t);
        }
        self.now = self.now.max(to);
    }

    fn unplug(&mut self) {
        self.clients.iter_mut().for_each(|c| c.gone = true);
    }

    fn live(&self) -> usize {
        self.clients.iter().filter(|c| !c.closed).count()
    }
}

#[derive(Clone)]
struct Sim(Rc<RefCell<Machine>>);

struct Fd {
    sim: Sim,
    n: usize,
}

impl Drop for Fd {
    fn drop(&mut self) {
        self.sim.0.borrow_mut().clients[self.n].closed = true;
    }
}

const CLEAN: SwitchPath = SwitchPath {
    cpld_ns: 50 * MS,
    keys_ns: 50 * MS,
    bus_ns: 0,
};

impl Sim {
    fn new(path: SwitchPath) -> Sim {
        Sim(Rc::new(RefCell::new(Machine {
            now: START,
            line: false,
            cached: false,
            key: None,
            key_bytes: 16,
            moves: VecDeque::new(),
            path,
            cpld_due: None,
            keys_due: None,
            lose_cpld_status: false,
            lose_line_read: false,
            after_state_ns: 0,
            ignore_clock: false,
            refuse_clock: false,
            inputs: vec![GPIO_KEYS],
            opens: 0,
            clients: Vec::new(),
            calls: Vec::new(),
        })))
    }

    fn get(&self) -> Ref<'_, Machine> {
        self.0.borrow()
    }

    fn edit(&self) -> RefMut<'_, Machine> {
        self.0.borrow_mut()
    }

    fn events(&self) -> MuteEvents<EvdevPairOpener<Sim>> {
        MuteEvents::new(self.opener(), Polarity::SetMeansMuted)
    }

    fn opener(&self) -> EvdevPairOpener<Sim> {
        EvdevPairOpener {
            sys: self.clone(),
            path: PATH.into(),
        }
    }

    fn at(&self, ms: u64) {
        self.edit().advance(START + ms * MS);
    }

    fn poll(&self, s: &mut MuteEvents<EvdevPairOpener<Sim>>) -> Poll {
        s.poll(|| self.monotonic_ns().unwrap())
    }
}

fn errno(n: i32) -> io::Error {
    io::Error::from_raw_os_error(n)
}

fn fill(arg: &mut [u8], data: &[u8]) -> usize {
    let n = arg.len().min(data.len());
    arg[..n].copy_from_slice(&data[..n]);
    n
}

impl Syscalls for Sim {
    type Fd = Fd;

    fn open(&self, path: &Path, flags: i32) -> io::Result<Fd> {
        assert_eq!(path, Path::new(PATH));
        let mut m = self.edit();
        let input = match m.inputs.len() {
            0 => return Err(errno(ENXIO)),
            n => m.inputs[m.opens % n].clone(),
        };
        m.opens += 1;
        m.calls.push(Call::Open(flags));
        m.clients.push(Client {
            nonblocking: flags & O_NONBLOCK != 0,
            input: Some(input),
            ..Client::default()
        });
        Ok(Fd {
            sim: self.clone(),
            n: m.clients.len() - 1,
        })
    }

    fn node(&self, fd: &Fd) -> io::Result<Node> {
        Ok(Node {
            char_device: true,
            rdev: self.get().clients[fd.n].input.as_ref().unwrap().rdev,
        })
    }

    fn ioctl(&self, fd: &Fd, request: u64, arg: &mut [u8]) -> io::Result<usize> {
        let mut m = self.edit();
        assert_eq!((request >> 8) & 0xff, u64::from(b'E'));
        assert_eq!(arg.len(), request_bytes(request));
        if m.clients[fd.n].gone {
            return Err(errno(ENODEV));
        }
        let input = m.clients[fd.n].input.clone().unwrap();
        if request == EVIOCSCLOCKID {
            m.calls.push(Call::Clock(fd.n));
            let clock = i32::from_ne_bytes(arg.try_into().unwrap());
            if m.refuse_clock || clock != CLOCK_MONOTONIC {
                return Err(errno(EINVAL));
            }
            let ignore = m.ignore_clock;
            let c = &mut m.clients[fd.n];
            if !c.monotonic && !ignore {
                c.monotonic = true;
                if !c.queue.is_empty() {
                    c.queue.clear();
                    c.readable = 0;
                    let t = m.now;
                    m.clients[fd.n].pass(t, 0, 3, 0);
                }
            }
            return Ok(0);
        }
        assert_eq!(request >> 30, 2, "a read request");
        match request & 0xff {
            0x02 => Ok(fill(arg, &input.id)),
            0x06 => Ok(fill(arg, format!("{}\0", input.name).as_bytes())),
            0x07 => Ok(fill(arg, format!("{}\0", input.phys).as_bytes())),
            0x18 => {
                m.calls.push(Call::Keys(fd.n));
                arg.fill(0);
                if let Some(key) = m.key {
                    arg[usize::from(key / 8)] |= 1 << (key % 8);
                }
                Ok(m.key_bytes)
            }
            0x1b => {
                m.calls.push(Call::State(fd.n));
                let cached = m.cached;
                let c = &mut m.clients[fd.n];
                c.queue.retain(|e| e.kind != 5);
                c.readable = c.queue.len();
                arg.fill(0);
                arg[1] = u8::from(cached) << 6;
                let to = m.now + m.after_state_ns;
                m.advance(to);
                Ok(arg.len())
            }
            0x20 => {
                arg.fill(0);
                arg[0] = 1 | 1 << 5;
                Ok(arg.len())
            }
            0x25 => {
                arg.fill(0);
                arg[1] = 1 << 6;
                Ok(arg.len())
            }
            _ => Err(errno(EINVAL)),
        }
    }

    fn read(&self, fd: &Fd, buf: &mut [u8]) -> io::Result<usize> {
        let mut m = self.edit();
        m.calls.push(Call::Read(fd.n));
        let c = &mut m.clients[fd.n];
        assert!(c.nonblocking, "a blocking read would stall the sensor");
        if c.gone {
            return Err(errno(ENODEV));
        }
        let n = c.readable.min(buf.len() / EVENT_BYTES);
        if n == 0 {
            return Err(errno(EAGAIN));
        }
        for (e, out) in c.queue.drain(..n).zip(buf.as_chunks_mut::<EVENT_BYTES>().0) {
            out.copy_from_slice(&e.encode());
        }
        c.readable -= n;
        Ok(n * EVENT_BYTES)
    }

    fn monotonic_ns(&self) -> io::Result<u64> {
        Ok(self.get().now)
    }
}

fn kinds(p: &Poll) -> Vec<MuteReading> {
    p.readings.iter().map(|r| r.reading).collect()
}

use MuteReading::{Muted, Unknown, Unmuted};

#[test]
fn the_pair_refuses_a_held_or_unreadable_mute_key() {
    for (key, bytes) in [(Some(113), 16), (None, 14), (None, 17), (None, 0)] {
        let sim = Sim::new(CLEAN);
        sim.edit().key = key;
        sim.edit().key_bytes = bytes;
        let mut events = sim.events();
        let poll = sim.poll(&mut events);
        assert!(matches!(poll.status, Status::QueryFailed(_)));
        assert_eq!(kinds(&poll), [Unknown]);
        assert_eq!(sim.get().live(), 0);
    }
    let sim = Sim::new(CLEAN);
    sim.edit().key = Some(115);
    let mut events = sim.events();
    assert_eq!(sim.poll(&mut events).status, Status::Verifying);
    assert_eq!(kinds(&sim.poll(&mut events)), [Unmuted]);
}

#[test]
fn the_pair_is_two_nonblocking_descriptors_with_one_job_each() {
    let sim = Sim::new(CLEAN);
    let mut s = sim.events();
    assert_eq!(sim.poll(&mut s).status, Status::Verifying);
    assert_eq!(kinds(&sim.poll(&mut s)), [Unmuted]);
    let m = sim.get();
    assert_eq!(
        m.calls,
        [
            Call::Open(O_NONBLOCK),
            Call::Open(O_NONBLOCK),
            Call::Clock(0),
            Call::Keys(1),
            Call::State(1),
            Call::Read(0),
            Call::State(1),
            Call::Read(0),
        ]
    );
    assert!(m.clients[0].monotonic && !m.clients[1].monotonic);
    assert_eq!(m.live(), 2);
}

#[test]
fn both_edges_reach_the_event_descriptor_with_their_monotonic_times() {
    let sim = Sim::new(CLEAN);
    let mut s = sim.events();
    sim.poll(&mut s);
    sim.poll(&mut s);
    sim.edit().moves = VecDeque::from([(START + 10 * MS, true), (START + 130 * MS, false)]);
    sim.at(105);
    assert_eq!(kinds(&sim.poll(&mut s)), [Unmuted], "still in the debounce");
    sim.at(240);
    let p = sim.poll(&mut s);
    assert!(!sim.get().cached, "the state alone says nothing happened");
    let edges: Vec<_> = p.edges.iter().map(|e| (e.raw, e.at_ns)).collect();
    assert_eq!(edges, [(true, START + 110 * MS), (false, START + 230 * MS)]);
    assert_eq!(
        p.readings,
        [TimedReading {
            reading: Muted,
            taken_ns: START + 110 * MS
        }]
    );
    sim.at(250);
    let p = sim.poll(&mut s);
    assert_eq!(
        p.readings,
        [TimedReading {
            reading: Unmuted,
            taken_ns: START + 250 * MS
        }]
    );
}

#[test]
fn a_press_between_the_state_and_the_events_is_not_unmuted() {
    let sim = Sim::new(CLEAN);
    let mut s = sim.events();
    sim.poll(&mut s);
    sim.poll(&mut s);
    sim.edit().moves = VecDeque::from([(START + 10 * MS, true)]);
    sim.at(109);
    sim.edit().after_state_ns = 2 * MS;
    let p = sim.poll(&mut s);
    assert_eq!((p.raw, p.edges.len()), (Some(false), 1));
    assert_eq!(p.status, Status::StateMismatch);
    assert!(kinds(&p).contains(&Muted) && !kinds(&p).contains(&Unmuted));
    sim.edit().after_state_ns = 0;
    assert_eq!(kinds(&sim.poll(&mut s)), [Muted]);
}

#[test]
fn events_on_the_realtime_clock_are_never_taken_as_monotonic() {
    let sim = Sim::new(CLEAN);
    sim.edit().ignore_clock = true;
    let mut s = sim.events();
    sim.poll(&mut s);
    sim.poll(&mut s);
    sim.edit().moves = VecDeque::from([(START + 10 * MS, true)]);
    sim.at(120);
    let p = sim.poll(&mut s);
    assert_eq!(p.status, Status::BadTimestamp);
    assert!(!kinds(&p).contains(&Unmuted));
    assert!(p.readings.iter().all(|r| r.taken_ns <= START + 120 * MS));

    let sim = Sim::new(CLEAN);
    sim.edit().refuse_clock = true;
    let mut s = sim.events();
    for _ in 0..3 {
        let p = sim.poll(&mut s);
        assert_eq!(p.status, Status::ClockFailed(io::ErrorKind::InvalidInput));
        assert_eq!(kinds(&p), [Unknown]);
        assert_eq!(sim.get().live(), 0, "no descriptor is kept");
    }
}

#[test]
fn an_overflow_of_the_client_buffer_is_lost_events() {
    let sim = Sim::new(SwitchPath {
        cpld_ns: 0,
        keys_ns: 0,
        bus_ns: 0,
    });
    let mut s = sim.events();
    sim.poll(&mut s);
    sim.poll(&mut s);
    sim.edit().moves = (0..40)
        .map(|k| (START + (k + 1) * MS, k % 2 == 0))
        .collect();
    sim.at(50);
    let p = sim.poll(&mut s);
    assert_eq!(p.status, Status::EventsLost);
    assert!(!kinds(&p).contains(&Unmuted));
    assert_eq!(kinds(&sim.poll(&mut s)), [Unmuted]);
}

#[test]
fn overflow_checks_the_mute_key_on_the_state_descriptor_before_recovery() {
    for (key, bytes, blocked) in [
        (Some(113), 16, true),
        (None, 14, true),
        (None, 17, true),
        (Some(115), 15, false),
    ] {
        let sim = Sim::new(CLEAN);
        let mut s = sim.events();
        assert_eq!(sim.poll(&mut s).status, Status::Verifying);
        assert_eq!(kinds(&sim.poll(&mut s)), [Unmuted]);
        {
            let mut m = sim.edit();
            m.calls.clear();
            m.key = key;
            m.key_bytes = bytes;
            let now = m.now;
            m.clients[0].pass(now, 0, 3, 0);
            m.clients[0].pass(now, 0, 0, 0);
        }
        let p = sim.poll(&mut s);
        assert_eq!(p.status, Status::EventsLost);
        assert_eq!(kinds(&p), [Unknown]);
        assert!(matches!(sim.get().calls.last(), Some(Call::Keys(1))));
        sim.edit().key = None;
        sim.edit().key_bytes = 16;
        let next = sim.poll(&mut s);
        if blocked {
            assert_eq!(next.status, Status::BadSequence);
            assert_eq!(kinds(&next), [Unknown]);
        } else {
            assert_eq!(kinds(&next), [Unmuted]);
        }
    }
}

#[test]
fn the_same_input_is_taken_back_after_a_reopen() {
    let sim = Sim::new(CLEAN);
    let mut s = sim.events();
    sim.poll(&mut s);
    assert_eq!(kinds(&sim.poll(&mut s)), [Unmuted]);
    sim.edit().unplug();
    let p = sim.poll(&mut s);
    assert_eq!(kinds(&p), [Unknown]);
    assert!(matches!(p.status, Status::QueryFailed(_)), "{p:?}");
    sim.edit().inputs.clear();
    assert!(matches!(sim.poll(&mut s).status, Status::OpenFailed(_)));
    sim.edit().inputs = vec![Input {
        rdev: 0x0d44,
        ..GPIO_KEYS
    }];
    assert_eq!(sim.poll(&mut s).status, Status::Verifying);
    assert_eq!(kinds(&sim.poll(&mut s)), [Unmuted]);
    let m = sim.get();
    assert_eq!((m.live(), s.opens()), (2, 2));
    assert!(m.clients[2].monotonic, "the clock is set again");
}

#[test]
fn another_input_after_a_reopen_is_never_trusted() {
    let others = [
        Input {
            name: "gpio-keys-2",
            ..GPIO_KEYS
        },
        Input {
            phys: "gpio-keys/input1",
            ..GPIO_KEYS
        },
        Input {
            id: [0x19, 0, 2, 0, 1, 0, 0, 1],
            ..GPIO_KEYS
        },
    ];
    for other in others {
        let sim = Sim::new(CLEAN);
        let mut s = sim.events();
        sim.poll(&mut s);
        sim.poll(&mut s);
        sim.edit().unplug();
        sim.poll(&mut s);
        sim.edit().inputs = vec![other];
        for _ in 0..5 {
            let p = sim.poll(&mut s);
            assert_eq!(p.status, Status::IdentityChanged);
            assert_eq!(kinds(&p), [Unknown]);
            assert_eq!(sim.get().live(), 0);
        }
        sim.edit().inputs = vec![GPIO_KEYS];
        sim.poll(&mut s);
        assert_eq!(kinds(&sim.poll(&mut s)), [Unmuted]);
    }
}

fn bound<F: FnMut() -> io::Result<()>>(sim: &Sim, check: F) -> MuteEvents<BoundPairOpener<Sim, F>> {
    let opener = BoundPairOpener {
        pair: sim.opener(),
        input: EventNode {
            major: 13,
            minor: 65,
        },
        bound: check,
    };
    MuteEvents::new(opener, Polarity::Unverified)
}

const NODE_65: Input = Input {
    rdev: 0x0d41,
    ..GPIO_KEYS
};
const NODE_66: Input = Input {
    rdev: 0x0d42,
    ..GPIO_KEYS
};

#[test]
fn another_node_with_the_same_identity_is_refused_by_the_direct_diagnostic() {
    let refused = Status::OpenFailed(io::ErrorKind::InvalidData);
    let sim = Sim::new(CLEAN);
    sim.edit().inputs = vec![NODE_65];
    let mut s = bound(&sim, || Ok(()));
    let mut poll = || s.poll(|| sim.monotonic_ns().unwrap());
    assert_eq!(poll().status, Status::Verifying);
    assert_eq!(poll().status, Status::PolarityUnverified);
    sim.edit().unplug();
    assert!(matches!(poll().status, Status::QueryFailed(_)));
    sim.edit().inputs = vec![NODE_66];
    for _ in 0..3 {
        let p = poll();
        assert_eq!((p.status, p.raw), (refused, None));
        assert_eq!(sim.get().live(), 0, "both descriptors are closed");
    }
    sim.edit().inputs = vec![NODE_65];
    assert_eq!(poll().status, Status::Verifying);

    let sim = Sim::new(CLEAN);
    sim.edit().inputs = vec![NODE_66];
    let mut s = bound(&sim, || Ok(()));
    let first = s.poll(|| sim.monotonic_ns().unwrap());
    assert_eq!(first.status, refused, "also at the first open");
}

#[test]
fn the_binding_to_the_cpld_is_checked_with_both_descriptors_open_at_every_open() {
    let sim = Sim::new(CLEAN);
    sim.edit().inputs = vec![NODE_65];
    let wired = Cell::new(true);
    let checks = RefCell::new(Vec::new());
    let mut s = bound(&sim, || {
        checks.borrow_mut().push(sim.get().live());
        match wired.get() {
            true => Ok(()),
            false => Err(io::ErrorKind::InvalidData.into()),
        }
    });
    let mut poll = || s.poll(|| sim.monotonic_ns().unwrap());
    assert_eq!(poll().status, Status::Verifying);
    poll();
    assert_eq!(*checks.borrow(), [2]);
    sim.edit().unplug();
    poll();
    wired.set(false);
    let p = poll();
    assert_eq!(p.status, Status::OpenFailed(io::ErrorKind::InvalidData));
    assert_eq!(p.raw, None);
    wired.set(true);
    assert_eq!(poll().status, Status::Verifying);
    assert_eq!(*checks.borrow(), [2, 2, 2]);
}

#[test]
fn two_descriptors_of_different_inputs_are_refused() {
    let sim = Sim::new(CLEAN);
    sim.edit().inputs = vec![
        GPIO_KEYS,
        Input {
            rdev: 0x0d44,
            ..GPIO_KEYS
        },
    ];
    assert!(sim.opener().open().is_err());
    assert_eq!(
        sim.poll(&mut sim.events()).status,
        Status::OpenFailed(io::ErrorKind::Other)
    );

    let sim = Sim::new(CLEAN);
    sim.edit().inputs = vec![
        GPIO_KEYS,
        Input {
            phys: "other/input0",
            ..GPIO_KEYS
        },
    ];
    let pair: io::Result<EvdevPair<Sim>> = sim.opener().open();
    assert!(pair.is_ok(), "the node number alone does not tell");
    drop(pair);
    assert_eq!(
        sim.poll(&mut sim.events()).status,
        Status::IdentityFailed(io::ErrorKind::InvalidData)
    );
}

#[derive(Clone)]
struct Trial {
    policy: Policy,
    path: SwitchPath,
    moves: Vec<(u64, bool)>,
    seconds: u64,
    pause_after_ms: Option<u64>,
    hardware: bool,
    hardware_until_ms: u64,
    lose_cpld_status: bool,
    lose_line_read: bool,
    unplug_at_ms: Option<(u64, Input)>,
    loud: bool,
}

const PRESS_MS: u64 = 1_000;
const RELEASE_MS: u64 = 1_700;

impl Trial {
    fn new(policy: Policy, path: SwitchPath) -> Trial {
        Trial {
            policy,
            path,
            moves: vec![(PRESS_MS, true), (RELEASE_MS, false)],
            seconds: 4,
            pause_after_ms: None,
            hardware: false,
            hardware_until_ms: 3_600_000,
            lose_cpld_status: false,
            lose_line_read: false,
            unplug_at_ms: None,
            loud: false,
        }
    }

    fn latency(policy: Policy, latency_ms: u64, phase_ms: u64) -> Trial {
        let path = SwitchPath {
            cpld_ns: 50 * MS,
            keys_ns: 50 * MS,
            bus_ns: (latency_ms - 100) * MS,
        };
        Trial {
            moves: vec![(PRESS_MS + phase_ms, true), (RELEASE_MS + phase_ms, false)],
            pause_after_ms: Some(PRESS_MS + phase_ms + latency_ms),
            ..Trial::new(policy, path)
        }
    }

    fn muted(&self, frame: usize) -> bool {
        let passed = |ms: u64| frame >= ms as usize * FRAMES_PER_MS;
        self.moves
            .iter()
            .rev()
            .find(|m| passed(m.0))
            .is_some_and(|m| m.1)
    }

    fn poll_times(&self) -> Vec<u64> {
        let end = self.seconds * 1_000;
        let Some(report) = self.pause_after_ms else {
            return (0..=end / 10).map(|k| START + k * 10 * MS).collect();
        };
        (0..=end / 10)
            .map(|k| START + k * 10 * MS)
            .filter(|t| !(START + report * MS..START + (report + 150) * MS).contains(t))
            .chain([START + report * MS - 1_000])
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn run(&self) -> Outcome {
        let sim = Sim::new(self.path);
        {
            let mut m = sim.edit();
            m.moves = self
                .moves
                .iter()
                .map(|&(ms, line)| (START + ms * MS, line))
                .collect();
            m.lose_cpld_status = self.lose_cpld_status;
            m.lose_line_read = self.lose_line_read;
        }
        let mut events = sim.events();
        let mut queue = ReadingQueue::new(16);
        let layout = Layout::ul9(Sku::Tlv320adc5140);
        let mut pipe = Pipeline::new(&layout, self.policy, true).unwrap();
        let mut polls = VecDeque::from(self.poll_times());
        let mut unplug = self.unplug_at_ms.clone();
        let mut o = Outcome::default();
        let frames = self.seconds as usize * 1_000 * FRAMES_PER_MS;
        for first in (0..frames).step_by(BLOCK) {
            let end_ns = START + ((first + BLOCK) / FRAMES_PER_MS) as u64 * MS;
            let mut confirmations = Vec::new();
            while polls.front().is_some_and(|&t| t <= end_ns) {
                let t = polls.pop_front().unwrap();
                sim.edit().advance(t);
                if unplug.as_ref().is_some_and(|u| START + u.0 * MS <= t) {
                    let mut m = sim.edit();
                    m.unplug();
                    m.inputs = vec![unplug.take().unwrap().1];
                }
                let p = sim.poll(&mut events);
                o.statuses.push(p.status);
                for r in p.readings {
                    queue.push(r);
                }
                if self.hardware && t < START + self.hardware_until_ms * MS {
                    confirmations.push(TimedReading {
                        reading: if sim.get().line { Muted } else { Unmuted },
                        taken_ns: sim.monotonic_ns().unwrap(),
                    });
                }
            }
            sim.edit().advance(end_ns);
            pipe.anchor(Anchor {
                frame: pipe.gate().frames() + BLOCK as u64,
                mono_ns: sim.monotonic_ns().unwrap(),
                uncertainty_ns: 0,
            });
            for r in queue.drain() {
                pipe.observe(r);
            }
            for r in confirmations {
                pipe.confirm_simulated(r);
            }
            let channel: Vec<i32> = (first..first + BLOCK)
                .map(|i| match (self.loud, self.muted(i)) {
                    (false, _) => (i as i32 + 1) << 2,
                    (true, true) => 1 << 29,
                    (true, false) => 1,
                })
                .collect();
            let out = pipe.process(&vec![channel; layout.roles.len()]);
            o.wide.extend(&out.wideband[0]);
            o.voice.extend(&out.voice_mics[0]);
            assert!(out.wideband.iter().all(|w| w == &out.wideband[0]));
        }
        o.events = pipe.gate().events().to_vec();
        o.state = pipe.gate().state().err();
        if !self.loud {
            let sources: Vec<usize> = o
                .wide
                .iter()
                .map(|&v| (f64::from(v) * FULL_SCALE).round() as usize >> 2)
                .filter(|&v| v != 0)
                .map(|v| v - 1)
                .collect();
            o.leaked = sources.iter().filter(|&&s| self.muted(s)).count();
            let press = self.moves[0].0 as usize * FRAMES_PER_MS;
            let release = self.moves.last().unwrap().0 as usize * FRAMES_PER_MS;
            o.before = sources.iter().filter(|&&s| s < press).count();
            o.after = sources.iter().filter(|&&s| s >= release).count();
            o.open_at_press = open_at(&o.events, press as u64);
        }
        o
    }
}

#[derive(Default)]
struct Outcome {
    events: Vec<Event>,
    state: Option<Closed>,
    statuses: Vec<Status>,
    wide: Vec<f32>,
    voice: Vec<f32>,
    leaked: usize,
    before: usize,
    after: usize,
    open_at_press: bool,
}

impl Outcome {
    fn released_around_the_mute(&self) -> bool {
        self.open_at_press && self.before > 100 * FRAMES_PER_MS && self.after > 100 * FRAMES_PER_MS
    }
}

const SLACK: usize = 24 + FRAMES_PER_MS;

fn worst_leak(policy: Policy, latency_ms: u64) -> usize {
    (0..10)
        .map(|phase_ms| {
            let o = Trial::latency(policy, latency_ms, phase_ms).run();
            assert!(o.released_around_the_mute(), "{latency_ms} ms");
            o.leaked
        })
        .max()
        .unwrap()
}

#[test]
fn a_70_ms_margin_leaks_30_and_35_ms_on_the_path_of_the_kernel_source() {
    let policy = Policy::synthetic_with_latency(96_000, 70);
    for (latency_ms, leak_ms) in [(100, 30), (105, 35), (150, 80)] {
        let leaked = worst_leak(policy, latency_ms);
        let leak = leak_ms * FRAMES_PER_MS;
        assert!(
            (leak - SLACK..=leak).contains(&leaked),
            "{latency_ms} ms leaked {leaked} frames"
        );
    }
}

#[test]
fn the_synthetic_margin_covers_the_tried_latencies_up_to_its_value() {
    for latency_ms in [100, 105, 106, 150, 200, 249, 250] {
        let policy = Policy::synthetic(96_000);
        assert_eq!(worst_leak(policy, latency_ms), 0, "{latency_ms} ms");

        let loud = Trial {
            loud: true,
            ..Trial::latency(policy, latency_ms, 1)
        }
        .run();
        let peak = |x: &[f32]| x.iter().fold(0f32, |a, v| a.max(v.abs()));
        assert!(peak(&loud.wide) > 0.0 && peak(&loud.voice) > 0.0);
        assert!(peak(&loud.wide) < 1e-8, "{latency_ms} ms");
        assert!(peak(&loud.voice) < 1e-8, "{latency_ms} ms");
    }
}

#[test]
fn limit_a_press_beyond_the_synthetic_margin_leaks_the_excess() {
    for (latency_ms, leak_ms) in [(300, 50), (400, 150), (600, 350)] {
        let leaked = worst_leak(Policy::synthetic(96_000), latency_ms);
        let leak = leak_ms * FRAMES_PER_MS;
        assert!(
            (leak - SLACK..=leak).contains(&leaked),
            "{latency_ms} ms leaked {leaked} frames"
        );
    }
}

#[test]
fn limit_a_bouncing_line_postpones_the_debounce_beyond_any_margin() {
    let mut moves: Vec<_> = (0..21).map(|k| (PRESS_MS + 40 * k, k % 2 == 0)).collect();
    moves.push((3_000, false));
    let trial = Trial {
        moves,
        seconds: 5,
        ..Trial::new(Policy::synthetic(96_000), CLEAN)
    };
    let o = trial.run();
    assert!(o.released_around_the_mute());
    let reported = o
        .events
        .iter()
        .find_map(|e| match e {
            Event::Closed { frame, .. } => Some(*frame as usize / FRAMES_PER_MS),
            _ => None,
        })
        .unwrap();
    assert!(reported as u64 >= PRESS_MS + 800 + 90, "{reported}");
    assert!(o.leaked > 200 * FRAMES_PER_MS, "{}", o.leaked);
}

#[test]
fn limit_a_lost_transfer_hides_the_whole_press_from_the_cache() {
    for cpld in [true, false] {
        let o = Trial {
            lose_cpld_status: cpld,
            lose_line_read: !cpld,
            ..Trial::new(Policy::synthetic(96_000), CLEAN)
        }
        .run();
        assert!(o.open_at_press);
        assert!(o.statuses[1..].iter().all(|s| *s == Status::Ok));
        assert_eq!(o.leaked, (RELEASE_MS - PRESS_MS) as usize * FRAMES_PER_MS);
    }
}

fn simulated(bound_ms: u32) -> Policy {
    Policy::simulated(
        96_000,
        Evidence {
            polarity: Polarity::SetMeansMuted,
            latency_bound_ms: NonZeroU32::new(bound_ms),
        },
    )
}

#[test]
fn the_live_rules_close_when_the_hardware_disagrees_with_a_lost_event() {
    for cpld in [true, false] {
        let trial = Trial {
            hardware: true,
            lose_cpld_status: cpld,
            lose_line_read: !cpld,
            ..Trial::new(simulated(110), CLEAN)
        };
        let o = trial.run();
        assert!(o.before > 100 * FRAMES_PER_MS && o.after > 100 * FRAMES_PER_MS);
        assert!(o.statuses[1..].iter().all(|s| *s == Status::Ok));
        assert_eq!(o.leaked, 0);
        assert!(o.events.iter().any(
            |e| matches!(e, Event::Closed { reason: Closed::Muted, frame, .. }
                if frame.abs_diff((PRESS_MS as usize * FRAMES_PER_MS) as u64) <= BLOCK as u64)
        ));
    }
}

#[test]
fn the_live_rules_stay_closed_without_proof_and_close_when_it_stops() {
    let none = Trial {
        hardware: true,
        ..Trial::new(Policy::simulated(96_000, Evidence::NONE), CLEAN)
    }
    .run();
    assert!(none.wide.iter().all(|&v| v == 0.0));
    assert_eq!(none.state, Some(Closed::Unproven));

    let cache_only = Trial::new(simulated(110), CLEAN).run();
    assert!(cache_only.wide.iter().all(|&v| v == 0.0));
    assert_eq!(cache_only.state, Some(Closed::HardwareUnconfirmed));

    let stops = Trial {
        hardware: true,
        hardware_until_ms: PRESS_MS - 10,
        lose_cpld_status: true,
        ..Trial::new(simulated(110), CLEAN)
    }
    .run();
    assert!(stops.open_at_press && stops.before > 0);
    assert_eq!((stops.leaked, stops.after), (0, 0));
    assert_eq!(stops.state, Some(Closed::HardwareUnconfirmed));
}

#[test]
fn losing_the_input_closes_the_pipeline_and_only_the_same_input_reopens_it() {
    let other = Input {
        phys: "other/input0",
        ..GPIO_KEYS
    };
    for (next, returns) in [(GPIO_KEYS, true), (other, false)] {
        let o = Trial {
            moves: vec![(3_900, true)],
            unplug_at_ms: Some((800, next)),
            ..Trial::new(Policy::synthetic(96_000), CLEAN)
        }
        .run();
        assert!(o.before > 0);
        let lost = 800 * FRAMES_PER_MS as u64;
        assert!(
            matches!(o.events[..], [Event::Opened { .. }, Event::Closed { reason: Closed::Unknown, frame, .. }, ..]
            if frame <= lost && frame + BLOCK as u64 >= lost),
            "{:?}",
            o.events
        );
        assert_eq!(o.events.len() > 2, returns, "{:?}", o.events);
        assert_eq!(o.statuses.contains(&Status::IdentityChanged), !returns);
    }
}

#[test]
fn only_event_nodes_of_the_input_major_are_event_devices() {
    let char_device = |rdev| Node {
        char_device: true,
        rdev,
    };
    for rdev in [0x0d40, 0x0d43, 0x0d5f, 0x10_0d00] {
        assert!(is_event_device(char_device(rdev)), "{rdev:#x}");
        let other = Node {
            char_device: false,
            rdev,
        };
        assert!(!is_event_device(other), "{rdev:#x}");
    }
    for rdev in [
        0x0103, 0x0d00, 0x0d20, 0x0d3f, 0x0d60, 0x0dff, 0x7443, 0x10_7400,
    ] {
        assert!(!is_event_device(char_device(rdev)), "{rdev:#x}");
    }
}
