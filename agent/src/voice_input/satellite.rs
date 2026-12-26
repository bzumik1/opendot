use super::{
    Action, Blocks, FRAMES_PER_MS, LOST_FRAMES, Options, Period, Profile, SEED, console, recording,
};
use crate::{
    keys::Keys,
    satellite::{self, Built, Exit, Input as Pcm, Microphone, Opened, Pace, Satellite, Sink, Slot},
    voice::Voice,
};
use micprobe::{frame::UL9_RATE, mute::Closed};
use opendot_peripherals::{improv::buttons::Decision, scene::Mute as Level};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};
use voice_input::{
    Clock, Input, Reason, State,
    simulation::{Microphones, START_NS, policy},
};

const OFF: u8 = 0;
const ON: u8 = 1;
const UNKNOWN: u8 = 2;
const PERIOD: u64 = 1920;
const MAX_REFUSED: u32 = 1_000_000;

#[derive(Default)]
pub(super) struct Control {
    fail: AtomicBool,
    refuse: AtomicU32,
    action: AtomicBool,
    switch: AtomicU8,
    opens: AtomicU32,
    closes: AtomicU32,
}

impl Control {
    pub(super) fn fail(&self) {
        self.fail.store(true, Ordering::SeqCst);
    }

    pub(super) fn refuse(&self, opens: u32) {
        self.refuse.store(opens, Ordering::SeqCst);
    }

    pub(super) fn action(&self) {
        self.action.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn opens(&self) -> u32 {
        self.opens.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn closes(&self) -> u32 {
        self.closes.load(Ordering::SeqCst)
    }

    fn level(&self) -> Level {
        match self.switch.load(Ordering::SeqCst) {
            OFF => Level::Off,
            ON => Level::On,
            _ => Level::Unknown,
        }
    }
}

struct World {
    microphones: Microphones,
    speech: Vec<Arc<[i16]>>,
    blocks: Blocks,
    stepped: Option<Arc<AtomicU64>>,
    real: Clock,
    clock: Clock,
    profile: Profile,
}

impl World {
    fn act(&mut self, action: Action) {
        match action {
            Action::Press(ms) => {
                let (at, reported) = self.microphones.press(ms * FRAMES_PER_MS);
                eprintln!("input: pressed at frame {at}, reported at frame {reported}");
            }
            Action::Release => self.release(0),
            Action::Pulse(ms) => {
                self.microphones.press(0);
                self.release(ms * FRAMES_PER_MS);
            }
            Action::Xrun => {}
            Action::Gap => self.microphones.lose_frames(LOST_FRAMES),
            Action::Clock => self.microphones.mistime(super::CLOCK_ERROR_NS),
            Action::Drift(ppm) => self.microphones.drift(ppm),
            Action::Events => self.microphones.switch().lose_events(),
            Action::Unplug => self.microphones.switch().unplug(super::UNPLUGGED_NS),
            Action::Stall => thread::sleep(super::STALL),
            Action::Say(number) => {
                let recording = number.checked_sub(1).and_then(|i| self.speech.get(i));
                match recording {
                    Some(speech) => {
                        let (from, to) = self.microphones.say(Arc::clone(speech));
                        eprintln!("input: speaking from frame {from} to frame {to}");
                    }
                    None => eprintln!("input: no recording {number}"),
                }
            }
            Action::Report => eprintln!(
                "input: {} blocks, at frame {}",
                self.blocks.count,
                self.microphones.frame()
            ),
        }
    }

    fn release(&mut self, after: u64) {
        if let Some(at) = self.microphones.release(after) {
            eprintln!("input: released at frame {at}");
        }
    }
}

struct Sim {
    world: Arc<Mutex<World>>,
    queue: Arc<Mutex<Receiver<Action>>>,
    control: Arc<Control>,
    input: Input<voice_input::simulation::Switch>,
    seen: State,
}

fn publish(seen: &mut State, control: &Control, state: State) -> State {
    if state != *seen {
        match state {
            State::Open => eprintln!("input: open"),
            State::Rearming => eprintln!("input: rearming"),
            State::Closed(reason) => eprintln!("input: closed, {reason}"),
        }
    }
    *seen = state;
    let level = match state {
        State::Closed(Reason::Gate(Closed::Muted)) => ON,
        State::Open
        | State::Rearming
        | State::Closed(Reason::Gate(Closed::Settling | Closed::RateUnqualified)) => OFF,
        State::Closed(_) => UNKNOWN,
    };
    control.switch.store(level, Ordering::SeqCst);
    state
}

impl Pcm for Sim {
    fn period(&mut self, hear: &mut dyn FnMut(&[f32], u64)) -> Result<State, String> {
        if self.control.fail.swap(false, Ordering::SeqCst) {
            self.control.switch.store(UNKNOWN, Ordering::SeqCst);
            return Err("the simulated capture failed".into());
        }
        let mut world = self.world.lock().unwrap_or_else(|e| e.into_inner());
        let mut xrun = false;
        if let Ok(queue) = self.queue.lock() {
            loop {
                match queue.try_recv() {
                    Ok(Action::Xrun) => xrun = true,
                    Ok(action) => world.act(action),
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
        }
        if xrun {
            world.microphones.lose_frames(LOST_FRAMES);
            let state = self.input.xrun();
            publish(&mut self.seen, &self.control, state);
        }
        let (block, captured) = world.microphones.block();
        world.blocks.add(block[0].len());
        let due = world.microphones.timebase().ns(world.microphones.frame());
        let (real, stepped) = (Arc::clone(&world.real), world.stepped.clone());
        drop(world);
        let period = Period::new(block);
        thread::sleep(Duration::from_nanos(due.saturating_sub(real())));
        if let Some(now) = stepped {
            now.store(due, Ordering::SeqCst);
        }
        let end_ns = captured.mono_ns.saturating_sub(captured.uncertainty_ns);
        let state = self
            .input
            .period_with(&period.0, captured, |samples| hear(samples, end_ns));
        Ok(publish(&mut self.seen, &self.control, state))
    }

    fn suspended(&self) -> bool {
        matches!(self.seen, State::Closed(Reason::Gate(Closed::Muted)))
    }

    fn close(self: Box<Self>) -> Result<(), String> {
        self.control.switch.store(UNKNOWN, Ordering::SeqCst);
        self.control.closes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Panel {
    control: Arc<Control>,
    stage: u8,
}

impl Keys for Panel {
    fn next(&mut self) -> io::Result<(Decision, bool, Level)> {
        thread::sleep(Duration::from_millis(5));
        let level = self.control.level();
        if self.stage == 1 {
            self.stage = 0;
            return Ok((Decision::Assist, false, level));
        }
        if self.control.action.swap(false, Ordering::SeqCst) {
            self.stage = 1;
            return Ok((Decision::Idle, true, level));
        }
        Ok((Decision::Idle, false, level))
    }

    fn window(&mut self, _voice: &Voice) -> io::Result<()> {
        eprintln!("Long Action press cancelled, the satellite has no Improv window");
        Ok(())
    }
}

struct Mic {
    world: Arc<Mutex<World>>,
    queue: Arc<Mutex<Receiver<Action>>>,
    control: Arc<Control>,
}

impl Microphone for Mic {
    fn open(&mut self) -> Result<Opened, String> {
        let left = self.control.refuse.load(Ordering::SeqCst);
        if left > 0 {
            self.control.refuse.store(left - 1, Ordering::SeqCst);
            return Err("the simulated microphone refuses to open".into());
        }
        let mut world = self.world.lock().unwrap_or_else(|e| e.into_inner());
        if world.stepped.is_none() {
            let target = world.microphones.timebase().frame((world.real)());
            let behind = target.saturating_sub(world.microphones.frame());
            world.microphones.lose_frames(behind / PERIOD * PERIOD);
        }
        let mut gate = policy(world.profile.latency_ms);
        if world.profile.age50 {
            gate.max_reading_age = (UL9_RATE / 20) as usize;
        }
        let clock = Arc::clone(&world.clock);
        let (input, tap) = Input::ul9(
            world.microphones.switch(),
            world.profile.polarity,
            0,
            gate,
            Arc::clone(&clock),
        )
        .ok_or("the simulated input refused its microphone or policy")?;
        drop(world);
        self.control.switch.store(UNKNOWN, Ordering::SeqCst);
        self.control.opens.fetch_add(1, Ordering::SeqCst);
        Ok(Opened {
            input: Box::new(Sim {
                world: Arc::clone(&self.world),
                queue: Arc::clone(&self.queue),
                control: Arc::clone(&self.control),
                input,
                seen: State::Closed(Reason::Gate(Closed::NoReading)),
            }),
            tap,
            keys: Box::new(Panel {
                control: Arc::clone(&self.control),
                stage: 0,
            }),
            clock,
        })
    }
}

type Wrap = Box<dyn FnOnce(Box<dyn Microphone>) -> Box<dyn Microphone>>;

pub(super) struct Parts {
    pub built: Built,
    pub control: Arc<Control>,
    pub actions: Sender<Action>,
    pub clock: Clock,
    pub timebase: voice_input::simulation::Timebase,
}

pub(super) fn assemble(
    profile: Profile,
    options: &Options,
    pace: Pace,
    exit: Exit,
    sink: Sink,
    wrap: Wrap,
) -> Result<Parts, String> {
    let detector = satellite::detector(options.wake_word.as_deref())?;
    let speech = options
        .speech
        .iter()
        .map(|path| recording(path))
        .collect::<Result<Vec<_>, _>>()?;
    let epoch = Instant::now();
    let real: Clock = Arc::new(move || START_NS + epoch.elapsed().as_nanos() as u64);
    let stepped = profile.stepped.then(|| Arc::new(AtomicU64::new(START_NS)));
    let clock: Clock = match stepped.clone() {
        Some(now) => Arc::new(move || now.load(Ordering::SeqCst)),
        None => Arc::clone(&real),
    };
    let microphones = Microphones::new(Arc::clone(&clock), SEED);
    let timebase = microphones.timebase();
    let world = Arc::new(Mutex::new(World {
        microphones,
        speech,
        blocks: Blocks::default(),
        stepped: stepped.clone(),
        real,
        clock: Arc::clone(&clock),
        profile,
    }));
    let (actions, queue) = channel();
    let control = Arc::new(Control::default());
    let slot: Slot = Arc::new(Mutex::new(None));
    let voice = satellite::voice(&slot);
    satellite::offer(&voice, detector.as_ref(), options.wake_audio, false);
    let mic = Mic {
        world,
        queue: Arc::new(Mutex::new(queue)),
        control: Arc::clone(&control),
    };
    let satellite = Satellite::new(
        wrap(Box::new(mic)),
        detector,
        &slot,
        voice,
        pace,
        exit,
        sink,
    );
    Ok(Parts {
        built: Built {
            voice: Arc::clone(&satellite.voice),
            console: Box::new(|_| {}),
            satellite,
        },
        control,
        actions,
        clock,
        timebase,
    })
}

fn extra(control: &Control, line: &str) -> bool {
    let words: Vec<_> = line.split_whitespace().collect();
    match words[..] {
        ["action"] => control.action(),
        ["fail"] => control.fail(),
        ["refuse", count] => match count.parse::<u32>() {
            Ok(count) if count <= MAX_REFUSED => control.refuse(count),
            _ => {
                eprintln!("voice: refused, use refuse N with N up to {MAX_REFUSED}");
            }
        },
        _ => return false,
    }
    true
}

pub fn simulated_satellite(profile: Profile, options: &Options) -> Result<Built, String> {
    let Parts {
        mut built,
        control,
        actions,
        clock,
        timebase,
        ..
    } = assemble(
        profile,
        options,
        Pace::default(),
        satellite::process_exit(),
        satellite::stderr(),
        Box::new(|mic| mic),
    )?;
    let voice = Arc::clone(&built.voice);
    let listens = match &options.wake_word {
        Some(_) => "on",
        None => "off",
    };
    built.console = Box::new(move |input| {
        eprintln!(
            "voice: simulated satellite, no microphone; commands on stdin: {}, action, fail, refuse N",
            super::COMMANDS
        );
        eprintln!("wake: {listens}");
        let mut handle = |line: &str| extra(&control, line);
        console(&voice, &clock, &timebase, &actions, input, &mut handle);
    });
    Ok(built)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        proto::Message,
        stop::Closing,
        voice::{Mute, SUBSCRIBE_REQUEST},
    };
    use std::{env, path::PathBuf};

    const LIMIT: Duration = Duration::from_secs(20);

    fn pace() -> Pace {
        Pace {
            initial: Duration::from_millis(20),
            max: Duration::from_millis(80),
            healthy: Duration::from_secs(60),
            tick: Duration::from_millis(5),
            join: Duration::from_millis(300),
            repeat: Duration::from_secs(3600),
            warmup: Duration::from_secs(2),
        }
    }

    fn options(wake_word: Option<PathBuf>, speech: Vec<PathBuf>) -> Options {
        Options {
            wake_word,
            speech,
            ..Options::default()
        }
    }

    struct Rig {
        voice: Arc<Voice>,
        control: Arc<Control>,
        actions: Sender<Action>,
        lines: Arc<Mutex<Vec<String>>>,
        codes: Arc<Mutex<Vec<i32>>>,
        latch: Arc<satellite::Latch>,
        handle: Mutex<Option<thread::JoinHandle<()>>>,
    }

    fn rig(options: &Options, wrap: Wrap) -> Rig {
        refusing(options, wrap, 0)
    }

    fn refusing(options: &Options, wrap: Wrap, refuse: u32) -> Rig {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let codes = Arc::new(Mutex::new(Vec::new()));
        let sink: Sink = {
            let lines = Arc::clone(&lines);
            Arc::new(move |text| lines.lock().unwrap().push(text.to_string()))
        };
        let exit: Exit = {
            let codes = Arc::clone(&codes);
            Arc::new(move |code| codes.lock().unwrap().push(code))
        };
        let profile = super::super::satellite_profile("simulated-satellite").unwrap();
        let Parts {
            built,
            control,
            actions,
            ..
        } = assemble(profile, options, pace(), exit, sink, wrap).unwrap();
        control.refuse(refuse);
        let Built {
            voice, satellite, ..
        } = built;
        let latch = Arc::clone(&satellite.latch);
        let handle = satellite.launch().unwrap();
        Rig {
            voice,
            control,
            actions,
            lines,
            codes,
            latch,
            handle: Mutex::new(Some(handle)),
        }
    }

    impl Rig {
        fn until(&self, what: &str, mut done: impl FnMut(&Rig) -> bool) {
            let end = Instant::now() + LIMIT;
            while !done(self) {
                assert!(Instant::now() < end, "timed out waiting for {what}");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn mute(&self) -> Mute {
            self.voice.status().mute
        }

        fn lines(&self) -> Vec<String> {
            self.lines.lock().unwrap().clone()
        }

        fn subscribe(&self) -> crate::voice::Link<'_> {
            let link = self.voice.attach().unwrap();
            let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
            link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
            link
        }

        fn stop(&self) {
            self.voice.close();
            assert!(
                self.latch
                    .wait_closed(Instant::now() + Duration::from_secs(5))
            );
            self.handle.lock().unwrap().take().unwrap().join().unwrap();
        }
    }

    fn plain() -> Wrap {
        Box::new(|mic| mic)
    }

    struct Wrapped(Box<dyn Microphone>, Box<dyn FnMut(Opened) -> Opened + Send>);

    impl Microphone for Wrapped {
        fn open(&mut self) -> Result<Opened, String> {
            self.0.open().map(&mut self.1)
        }
    }

    fn wrapped(tweak: impl FnMut(Opened) -> Opened + Send + 'static) -> Wrap {
        Box::new(move |mic| Box::new(Wrapped(mic, Box::new(tweak))))
    }

    struct Recorded {
        inner: Box<dyn Pcm>,
        samples: Arc<Mutex<Vec<i16>>>,
    }

    impl Pcm for Recorded {
        fn period(&mut self, hear: &mut dyn FnMut(&[f32], u64)) -> Result<State, String> {
            let samples = &self.samples;
            self.inner.period(&mut |block, end_ns| {
                let mut samples = samples.lock().unwrap();
                samples.extend(block.iter().map(|sample| voice_input::pcm(*sample)));
                drop(samples);
                hear(block, end_ns);
            })
        }

        fn suspended(&self) -> bool {
            self.inner.suspended()
        }

        fn close(self: Box<Self>) -> Result<(), String> {
            self.inner.close()
        }
    }

    struct Broken {
        inner: Box<dyn Pcm>,
        close: bool,
        panic_after: Option<u32>,
    }

    impl Pcm for Broken {
        fn period(&mut self, hear: &mut dyn FnMut(&[f32], u64)) -> Result<State, String> {
            if let Some(left) = self.panic_after.as_mut() {
                if *left == 0 {
                    panic!("scripted capture panic");
                }
                *left -= 1;
            }
            self.inner.period(hear)
        }

        fn suspended(&self) -> bool {
            self.inner.suspended()
        }

        fn close(self: Box<Self>) -> Result<(), String> {
            let Self { inner, close, .. } = *self;
            let result = inner.close();
            if close {
                Err("scripted close failure".into())
            } else {
                result
            }
        }
    }

    struct Failing(io::ErrorKind);

    impl Keys for Failing {
        fn next(&mut self) -> io::Result<(Decision, bool, Level)> {
            thread::sleep(Duration::from_millis(5));
            Err(self.0.into())
        }

        fn window(&mut self, _voice: &Voice) -> io::Result<()> {
            Ok(())
        }
    }

    struct Stuck(bool);

    impl Keys for Stuck {
        fn next(&mut self) -> io::Result<(Decision, bool, Level)> {
            if !std::mem::replace(&mut self.0, true) {
                return Ok((Decision::Idle, false, Level::Off));
            }
            thread::sleep(Duration::from_secs(3));
            Ok((Decision::Idle, false, Level::Off))
        }

        fn window(&mut self, _voice: &Voice) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_backoff_doubles_to_its_ceiling_and_resets_after_a_healthy_run() {
        let mut backoff = satellite::Backoff::new(Pace::default());
        let seconds: Vec<_> = (0..9)
            .map(|_| backoff.delay(Duration::ZERO).as_secs())
            .collect();
        assert_eq!(seconds, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(backoff.delay(Duration::from_secs(59)).as_secs(), 60);
        assert_eq!(backoff.delay(Duration::from_secs(60)).as_secs(), 1);
        assert_eq!(backoff.delay(Duration::ZERO).as_secs(), 2);
    }

    #[test]
    fn the_reporter_logs_a_change_and_one_repeat_an_hour() {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink: Sink = {
            let lines = Arc::clone(&lines);
            Arc::new(move |text| lines.lock().unwrap().push(text.to_string()))
        };
        let mut reporter = satellite::Reporter::new(sink, Duration::from_secs(3600));
        let start = Instant::now();
        reporter.failure("a", start);
        reporter.failure("a", start + Duration::from_secs(10));
        reporter.failure("b", start + Duration::from_secs(20));
        reporter.failure("b", start + Duration::from_secs(3000));
        reporter.failure("b", start + Duration::from_secs(3621));
        reporter.note("open");
        reporter.note("open");
        reporter.failure("b", start + Duration::from_secs(3700));
        assert_eq!(*lines.lock().unwrap(), ["a", "b", "b", "open", "b"]);
    }

    #[test]
    fn refusals_are_retried_and_logged_once() {
        let rig = refusing(&options(None, Vec::new()), plain(), 3);
        rig.until("the first open", |r| r.control.opens() == 1);
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        let lines = rig.lines();
        let refused: Vec<_> = lines
            .iter()
            .filter(|l| l.starts_with("microphone: refused"))
            .collect();
        assert_eq!(refused.len(), 1, "{lines:?}");
        assert!(refused[0].ends_with("; trying again"));
        assert!(lines.iter().any(|l| l == "microphone: open"), "{lines:?}");
        assert!(rig.codes.lock().unwrap().is_empty());
        rig.stop();
    }

    #[test]
    fn a_fault_aborts_the_run_and_the_next_session_serves_a_new_one() {
        let rig = rig(&options(None, Vec::new()), plain());
        let _link = rig.subscribe();
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        rig.until("a first run", |r| r.voice.start(4).is_ok());
        rig.until("the first run", |r| r.voice.status().run == 1);
        rig.control.fail();
        rig.until("the second open", |r| r.control.opens() == 2);
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        assert_eq!(rig.control.closes(), 1);
        rig.until("a new run", |r| {
            r.voice.start(4).is_ok() && r.voice.status().run == 2
        });
        assert!(rig.codes.lock().unwrap().is_empty());
        rig.stop();
        assert_eq!(rig.control.closes(), 2);
    }

    #[test]
    fn a_fault_clears_the_mute_and_the_switch_until_the_next_open() {
        let rig = rig(&options(None, Vec::new()), plain());
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        rig.control.refuse(1_000_000);
        rig.control.fail();
        rig.until("the closed input", |r| r.control.closes() == 1);
        rig.until("an unknown mute", |r| r.mute() == Mute::Unknown);
        assert!(rig.voice.listening().is_none());
        assert!(rig.voice.start(4).is_err());
        rig.stop();
    }

    #[test]
    fn a_muted_switch_stops_audio_and_the_session_stays_healthy() {
        let rig = rig(&options(None, Vec::new()), plain());
        let _link = rig.subscribe();
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        rig.until("a listening voice", |r| r.voice.listening().is_some());
        rig.actions.send(Action::Pulse(1500)).unwrap();
        rig.until("a muted microphone", |r| r.mute() == Mute::On);
        assert!(rig.voice.listening().is_none());
        rig.until("the muted line", |r| {
            r.lines().iter().any(|l| l == "microphone: muted")
        });
        thread::sleep(Duration::from_millis(300));
        assert_eq!(rig.control.opens(), 1);
        assert_eq!(rig.control.closes(), 0);
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        assert_eq!(rig.control.opens(), 1);
        rig.stop();
    }

    struct Held {
        inner: Box<dyn Pcm>,
        states: Vec<(State, u32)>,
        held: bool,
    }

    impl Pcm for Held {
        fn period(&mut self, hear: &mut dyn FnMut(&[f32], u64)) -> Result<State, String> {
            let Some((state, left)) = self.states.last_mut() else {
                self.held = false;
                return self.inner.period(hear);
            };
            let state = *state;
            *left = left.saturating_sub(1);
            if *left == 0 {
                self.states.pop();
            }
            self.held = true;
            self.inner.period(&mut |_, _| {}).map(|_| state)
        }

        fn suspended(&self) -> bool {
            self.held
        }

        fn close(self: Box<Self>) -> Result<(), String> {
            self.inner.close()
        }
    }

    fn held(states: &[(Closed, u32)]) -> Wrap {
        let states: Vec<_> = states
            .iter()
            .rev()
            .map(|&(closed, periods)| (State::Closed(Reason::Gate(closed)), periods))
            .collect();
        let mut first = Some(states);
        wrapped(move |mut opened| {
            if let Some(states) = first.take() {
                opened.input = Box::new(Held {
                    inner: opened.input,
                    states,
                    held: false,
                });
            }
            opened
        })
    }

    #[test]
    fn a_suspected_cut_is_not_reported_as_a_mute_and_stays_closed() {
        let rig = rig(
            &options(None, Vec::new()),
            held(&[(Closed::SuspectCut, u32::MAX)]),
        );
        rig.until("the cut line", |r| {
            r.lines()
                .iter()
                .any(|l| l.starts_with("microphone: closed after a suspected cut"))
        });
        assert_eq!(rig.mute(), Mute::Unknown);
        assert!(rig.voice.listening().is_none());
        thread::sleep(Duration::from_millis(2200));
        assert_eq!(rig.control.opens(), 1);
        assert_eq!(rig.control.closes(), 0);
        assert!(!rig.lines().iter().any(|l| l == "microphone: muted"));
        rig.stop();
    }

    #[test]
    fn an_unknown_mute_state_is_tolerated_briefly_and_then_reopens() {
        let rig = rig(
            &options(None, Vec::new()),
            held(&[(Closed::HardwareUnconfirmed, u32::MAX)]),
        );
        rig.until("a refusal", |r| {
            r.lines()
                .iter()
                .any(|l| l == "microphone: refused, the mute state is unknown; trying again")
        });
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        assert_eq!(rig.control.opens(), 2);
        assert!(!rig.lines().iter().any(|l| l == "microphone: muted"));
        rig.stop();
    }

    #[test]
    fn a_short_unknown_after_a_mute_does_not_end_the_session() {
        let rig = rig(
            &options(None, Vec::new()),
            held(&[(Closed::Muted, 20), (Closed::HardwareUnconfirmed, 3)]),
        );
        rig.until("the open line", |r| {
            r.lines().iter().any(|l| l == "microphone: open")
        });
        assert_eq!(rig.control.opens(), 1);
        assert_eq!(rig.lines(), ["microphone: muted", "microphone: open"]);
        rig.stop();
    }

    #[test]
    fn a_button_error_restarts_the_session() {
        let mut first = true;
        let wrap = wrapped(move |mut opened| {
            if std::mem::take(&mut first) {
                opened.keys = Box::new(Failing(io::ErrorKind::Other));
            }
            opened
        });
        let rig = rig(&options(None, Vec::new()), wrap);
        rig.until("the second open", |r| r.control.opens() == 2);
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        assert_eq!(rig.control.closes(), 1);
        assert!(
            rig.lines()
                .iter()
                .any(|l| l.starts_with("microphone: refused, the button service failed: ")),
            "{:?}",
            rig.lines()
        );
        assert!(rig.codes.lock().unwrap().is_empty());
        rig.stop();
    }

    #[test]
    fn a_button_worker_that_does_not_stop_ends_the_process() {
        let wrap = wrapped(|mut opened| {
            opened.keys = Box::new(Stuck(false));
            opened
        });
        let rig = rig(&options(None, Vec::new()), wrap);
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        rig.control.fail();
        rig.until("the exit", |r| !r.codes.lock().unwrap().is_empty());
        assert_eq!(*rig.codes.lock().unwrap(), [1]);
        assert_eq!(rig.mute(), Mute::Unknown);
        assert!(
            !rig.latch
                .wait_closed(Instant::now() + Duration::from_secs(5))
        );
        assert!(
            rig.lines()
                .iter()
                .any(|l| l.contains("did not stop in time") && l.ends_with("the service exits"))
        );
        rig.handle.lock().unwrap().take().unwrap().join().unwrap();
    }

    #[test]
    fn a_failed_close_ends_the_process() {
        let wrap = wrapped(|mut opened| {
            opened.input = Box::new(Broken {
                inner: opened.input,
                close: true,
                panic_after: None,
            });
            opened
        });
        let rig = rig(&options(None, Vec::new()), wrap);
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        rig.voice.close();
        rig.until("the exit", |r| !r.codes.lock().unwrap().is_empty());
        assert_eq!(*rig.codes.lock().unwrap(), [1]);
        assert_eq!(rig.mute(), Mute::Unknown);
        rig.handle.lock().unwrap().take().unwrap().join().unwrap();
    }

    #[test]
    fn a_panic_in_the_capture_thread_ends_the_process_with_the_mute_unknown() {
        let wrap = wrapped(|mut opened| {
            opened.input = Box::new(Broken {
                inner: opened.input,
                close: false,
                panic_after: Some(300),
            });
            opened
        });
        let rig = rig(&options(None, Vec::new()), wrap);
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        rig.until("the exit", |r| !r.codes.lock().unwrap().is_empty());
        assert_eq!(*rig.codes.lock().unwrap(), [1]);
        assert_eq!(rig.mute(), Mute::Unknown);
        assert!(rig.handle.lock().unwrap().take().unwrap().join().is_err());
    }

    #[test]
    fn shutdown_is_noticed_quickly_and_closes_the_input() {
        let rig = rig(&options(None, Vec::new()), plain());
        rig.until("an open microphone", |r| r.mute() == Mute::Off);
        let before = Instant::now();
        rig.voice.close();
        assert!(
            rig.latch
                .wait_closed(Instant::now() + Duration::from_secs(3))
        );
        assert!(before.elapsed() < Duration::from_secs(3));
        assert_eq!(rig.control.closes(), 1);
        assert!(rig.codes.lock().unwrap().is_empty());
        rig.handle.lock().unwrap().take().unwrap().join().unwrap();
    }

    #[test]
    fn shutdown_during_the_backoff_is_noticed_within_a_tick() {
        let rig = refusing(&options(None, Vec::new()), plain(), 1_000_000);
        rig.until("a refusal", |r| {
            r.lines()
                .iter()
                .any(|l| l.starts_with("microphone: refused"))
        });
        rig.stop();
        assert!(rig.codes.lock().unwrap().is_empty());
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL and OPENDOT_WAKE_WORD_SPEECH"]
    fn the_wake_word_starts_a_run_in_the_simulated_satellite() {
        let model = PathBuf::from(env::var_os("OPENDOT_WAKE_WORD_MODEL").unwrap());
        let speech = PathBuf::from(env::var_os("OPENDOT_WAKE_WORD_SPEECH").unwrap());
        let rig = rig(&options(Some(model), vec![speech]), plain());
        let _link = rig.subscribe();
        rig.until("a listening voice", |r| r.voice.listening().is_some());
        thread::sleep(Duration::from_millis(1500));
        rig.actions.send(Action::Say(1)).unwrap();
        rig.until("a run", |r| r.voice.status().run == 1);
        rig.stop();
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL and OPENDOT_WAKE_WORD_SPEECH"]
    fn a_word_and_the_command_after_it_reach_the_client_in_one_piece() {
        use crate::{
            api::tests::{noise_config, start},
            proto::{Fields, Value},
            voice::tests::{audio, connect, subscribe},
        };
        const HISTORY: usize = 24_000;
        const BLOCK: usize = 800;
        const MICROPHONE_NOISE: f32 = 1_200.0;
        const STEPS: usize = 6;
        const PAST_THE_VERDICT: Duration = Duration::from_millis(4_500);
        let model = PathBuf::from(env::var_os("OPENDOT_WAKE_WORD_MODEL").unwrap());
        let word = std::fs::read(env::var_os("OPENDOT_WAKE_WORD_SPEECH").unwrap()).unwrap();
        let word: Vec<[u8; 2]> = word.as_chunks::<2>().0.to_vec();
        let mut spoken = word.clone();
        spoken.extend([[0; 2]; BLOCK]);
        spoken.extend(word.iter().rev());
        let path = env::temp_dir().join(format!("opendot-one-breath-{}.pcm", std::process::id()));
        std::fs::write(&path, spoken.as_flattened()).unwrap();
        let samples = Arc::new(Mutex::new(Vec::new()));
        let rig = rig(
            &Options {
                wake_audio: Some(1500),
                ..options(Some(model), vec![path.clone()])
            },
            wrapped({
                let samples = Arc::clone(&samples);
                move |mut opened| {
                    opened.input = Box::new(Recorded {
                        inner: opened.input,
                        samples: Arc::clone(&samples),
                    });
                    opened
                }
            }),
        );
        std::fs::remove_file(&path).unwrap();
        let mut config = noise_config();
        config.voice = Some(Arc::clone(&rig.voice));
        let mut client = connect(start(config));
        subscribe(&mut client, 1 | 8);
        rig.until("a listening voice", |r| r.voice.listening().is_some());
        thread::sleep(Duration::from_millis(2000));
        rig.actions.send(Action::Say(1)).unwrap();
        let request = client.expect(90);
        let told = Fields::new(&request)
            .find_map(|field| match field.unwrap() {
                (7, Value::Varint(bytes)) => Some(bytes as usize),
                _ => None,
            })
            .unwrap();
        assert!(told.is_multiple_of(2));
        let told = told / 2;
        client.send(91, &[]);
        let answered = Instant::now();
        let mut sent: Vec<i16> = Vec::new();
        let mut confirmed = false;
        while sent.len() < told + 2 * word.len() + 8_000 || answered.elapsed() < PAST_THE_VERDICT {
            let frame = audio(&client.expect(106)).unwrap();
            assert_eq!(frame.len(), crate::voice::FRAME_BYTES);
            let frame = frame.as_chunks::<2>().0;
            sent.extend(frame.iter().map(|s| i16::from_le_bytes(*s)));
            if sent.len() >= 16_000 && !confirmed {
                client.send(92, &[8, 10]);
                confirmed = true;
            }
        }
        client.send(92, &[8, 2]);
        rig.stop();
        let samples = samples.lock().unwrap();
        let places = samples.windows(sent.len()).filter(|part| *part == sent);
        assert_eq!(places.count(), 1);
        let heard: Vec<f32> = sent.iter().map(|sample| f32::from(*sample)).collect();
        let spoken: Vec<f32> = spoken
            .iter()
            .map(|s| f32::from(i16::from_le_bytes(*s)))
            .collect();
        let alike = |at: usize, from: usize, len: usize| {
            let (a, b) = (&heard[at..at + len], &spoken[from..from + len]);
            let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>();
            dot(a, b) / (dot(a, a) * dot(b, b)).sqrt().max(1.0)
        };
        let at = (0..heard.len() - spoken.len())
            .max_by(|a, b| alike(*a, 0, word.len()).total_cmp(&alike(*b, 0, word.len())))
            .unwrap();
        let between = |index: usize, step: usize| {
            let next = spoken.get(index + 1).copied().unwrap_or(0.0);
            (spoken[index] * (STEPS - step) as f32 + next * step as f32) / STEPS as f32
        };
        let worst = |at: usize, step: usize| {
            (0..spoken.len())
                .step_by(BLOCK)
                .map(|from| {
                    let block = from..spoken.len().min(from + BLOCK);
                    let count = block.len() as f32;
                    let difference: f32 = block
                        .map(|index| (heard[at + index] - between(index, step)).powi(2))
                        .sum();
                    (difference / count).sqrt()
                })
                .fold(0.0, f32::max)
        };
        let difference = (at..=at + 1)
            .flat_map(|at| (0..STEPS).map(move |step| worst(at, step)))
            .fold(f32::INFINITY, f32::min);
        assert!(difference < MICROPHONE_NOISE, "{difference}");
        let end = at + word.len();
        assert!(told <= HISTORY && told + BLOCK > HISTORY, "{told}");
        assert!(
            at > 0 && end < told + 4_000 && end + 8_000 > told,
            "{end} {told}"
        );
    }
}
