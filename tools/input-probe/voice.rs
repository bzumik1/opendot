use crate::{
    Clock,
    input::{self, Input, Reason, State},
    send,
    simulation::{self, Microphones},
    tap::{Capture, Read, Session, Tap},
};
use micprobe::{
    evdev::{EvdevPair, EvdevPairOpener, Node, Syscalls, linux::Kernel},
    mute_sensor::{Opener, Status},
};
use std::{
    cell::RefCell,
    io,
    path::Path,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const PERIODS: usize = 60;

fn queued(tap: &Tap) -> u64 {
    let count = (PERIODS - 2) * 160 - tap.skipped_samples_since(10_000_000);
    assert!(count >= 160);
    count as u64
}

struct Check {
    tap: Tap,
    before: u64,
    revoke_by: usize,
    reads: usize,
}

#[derive(Clone, Default)]
struct Observed(Rc<RefCell<Option<Check>>>);

impl Syscalls for Observed {
    type Fd = <Kernel as Syscalls>::Fd;

    fn open(&self, path: &Path, flags: i32) -> io::Result<Self::Fd> {
        Kernel.open(path, flags)
    }

    fn node(&self, fd: &Self::Fd) -> io::Result<Node> {
        Kernel.node(fd)
    }

    fn ioctl(&self, fd: &Self::Fd, request: u64, arg: &mut [u8]) -> io::Result<usize> {
        Kernel.ioctl(fd, request, arg)
    }

    fn read(&self, fd: &Self::Fd, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(check) = self.0.borrow_mut().as_mut() {
            check.reads += 1;
            let discarded = check.tap.dropped() - check.before;
            if check.reads >= check.revoke_by {
                assert!(
                    discarded == queued(&check.tap),
                    "audio still queued before read {}",
                    check.reads
                );
            } else {
                assert_eq!(discarded, 0);
            }
        }
        Kernel.read(fd, buf)
    }

    fn monotonic_ns(&self) -> io::Result<u64> {
        Kernel.monotonic_ns()
    }
}

struct Fixture(EvdevPairOpener<Observed>);

impl input::sealed::Sealed for Fixture {}
impl input::SimulatedSwitch for Fixture {}

impl Opener for Fixture {
    type Device = EvdevPair<Observed>;

    fn open(&mut self) -> io::Result<Self::Device> {
        self.0.open()
    }
}

struct Stream {
    now: Arc<AtomicU64>,
    microphones: Microphones,
    input: Input<Fixture>,
    observer: Observed,
    tap: Tap,
}

impl Stream {
    fn new(path: &Path) -> Self {
        let now = Arc::new(AtomicU64::new(simulation::START_NS));
        let read = Arc::clone(&now);
        let clock: Clock = Arc::new(move || read.load(Ordering::SeqCst));
        let microphones = Microphones::new(Arc::clone(&clock), 83);
        let observer = Observed::default();
        let switch = Fixture(EvdevPairOpener {
            sys: observer.clone(),
            path: path.into(),
        });
        let (input, tap) = Input::ul9(
            switch,
            simulation::POLARITY,
            0,
            simulation::policy(simulation::SYNTHETIC_LATENCY_MS),
            clock,
        )
        .unwrap();
        Self {
            now,
            microphones,
            input,
            observer,
            tap,
        }
    }

    fn step(&mut self) -> State {
        let (block, captured) = self.microphones.block_of(960);
        self.now.store(captured.mono_ns, Ordering::SeqCst);
        let mut released = false;
        let period = micprobe::frame::Capture {
            rate: micprobe::frame::UL9_RATE,
            channels: block,
        }
        .to_s32le();
        let state = self.input.period_with(&period, captured, |samples| {
            assert_eq!(samples.len(), 160);
            released = true;
        });
        assert_eq!(released, state == State::Open);
        state
    }

    fn streaming(&mut self) -> Session {
        for n in 1..=250 {
            if self.step() == State::Open {
                assert!(n >= 25);
                break;
            }
        }
        let mut session = self.tap.start(usize::MAX).unwrap();
        for _ in 0..PERIODS {
            assert_eq!(self.step(), State::Open);
        }
        let mut out = [0; 160];
        assert_eq!(session.read(&mut out), Read::Samples);
        assert!(out.iter().any(|&v| v != 0));
        assert_eq!(session.capture(), Capture::Running);
        session
    }

    fn cut(&mut self, session: &mut Session, revoke_by: usize) -> Status {
        let before = self.tap.dropped();
        self.observer.0.replace(Some(Check {
            tap: self.tap.clone(),
            before,
            revoke_by,
            reads: 0,
        }));
        let State::Closed(Reason::Switch(status)) = self.step() else {
            panic!("unexpected input state {:?}", self.input.state());
        };
        assert_eq!(self.observer.0.take().unwrap().reads, revoke_by);
        assert_eq!(self.tap.dropped() - before, queued(&self.tap));
        assert!(self.tap.start(160).is_none());
        lost(session);
        status
    }
}

fn lost(session: &mut Session) {
    let mut out = [97; 160];
    assert_eq!(session.capture(), Capture::Lost);
    assert_eq!(session.read(&mut out), Read::Lost);
    assert_eq!(out, [97; 160]);
}

fn missing_edge(path: &Path) {
    let mut stream = Stream::new(path);
    let mut session = stream.streaming();
    send("mute-down");
    assert_eq!(stream.cut(&mut session, 2), Status::Changed);
    let late = EvdevPairOpener {
        sys: Kernel,
        path: path.into(),
    };
    let mut events = micprobe::mute_events::MuteEvents::new(late, simulation::POLARITY);
    let held = events.poll(|| Kernel.monotonic_ns().unwrap());
    assert!(matches!(held.status, Status::QueryFailed(_)));
    for _ in 0..7 {
        assert_eq!(
            stream.step(),
            State::Closed(Reason::Switch(Status::Changed))
        );
        lost(&mut session);
    }
    send("mute-up");
    for _ in 0..100 {
        assert_eq!(
            stream.step(),
            State::Closed(Reason::Switch(Status::BadSequence))
        );
        assert!(stream.tap.start(160).is_none());
        lost(&mut session);
    }
    println!("INPUT-MUTE key=1 held=refused revoked=1 missing_edge=blocked");
}

fn hidden_press(path: &Path) {
    let mut stream = Stream::new(path);
    let mut session = stream.streaming();
    send("mute-down");
    send("flood");
    assert_eq!(stream.cut(&mut session, 2), Status::EventsLost);
    for command in [None, Some("mute-up")] {
        if let Some(command) = command {
            send(command);
        }
        for _ in 0..100 {
            assert_eq!(
                stream.step(),
                State::Closed(Reason::Switch(Status::BadSequence))
            );
            assert!(stream.tap.start(160).is_none());
            lost(&mut session);
        }
    }
    println!("INPUT-HIDDEN revoked=1 held=blocked released=blocked");
}

pub fn run(path: &Path) {
    missing_edge(path);
    hidden_press(path);
    let mut stream = Stream::new(path);
    let mut first = stream.streaming();
    send("mute");
    send("open");
    send("flood");
    assert_eq!(stream.cut(&mut first, 2), Status::EventsLost);
    let mut second = stream.streaming();
    lost(&mut first);
    send("remove");
    assert!(matches!(stream.cut(&mut second, 1), Status::QueryFailed(_)));
    assert!(matches!(
        stream.step(),
        State::Closed(Reason::Switch(Status::OpenFailed(_)))
    ));
    assert!(stream.tap.start(160).is_none());
    println!("INPUT-VOICE streaming=2 lost=1 recovered=1 removed=1");
}
