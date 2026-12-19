use crate::{
    Console, Options,
    voice::{
        AudioSource, Capture as Captures, FRAME_BYTES, FRAME_SAMPLES, Mute, SAMPLE_RATE, Supply,
        Timing, Voice,
    },
    wake::Listener,
};
use micprobe::mute::Closed;
use std::{
    fs,
    io::{self, BufRead, Read},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};
use voice_input::{
    Clock, Input, MAX_LATENCY_MS, Polarity, Reason, Session, State, Tap,
    simulation::{Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, Switch, Timebase, policy},
};
use wake_word::{Detector, MAX_MODEL};

const COMMANDS: &str = "start FRAMES, stop, status, press LATENCY_MS, release, pulse MS, xrun, gap, clock, drift PPM, events, unplug, stall, say RECORDING";
const MAX_LINE: u64 = 64;
const SEED: u64 = 0x9E37_79B9;
const FRAMES_PER_MS: u64 = 96;
const MAX_MS: u64 = 1000;
const MAX_DRIFT_PPM: i32 = 2000;
const LOST_FRAMES: u64 = 4800;
const CLOCK_ERROR_NS: u64 = 40_000_000;
const UNPLUGGED_NS: u64 = 400_000_000;
const LATE_NS: u64 = 50_000_000;
const MAX_SPEECH: usize = 60 * SAMPLE_RATE * 2;
const STALL: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Press(u64),
    Release,
    Pulse(u64),
    Xrun,
    Gap,
    Clock,
    Drift(i32),
    Events,
    Unplug,
    Stall,
    Say(usize),
    Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Start(u32),
    Stop,
    Simulate(Action),
}

pub struct TapSource(pub Session);

impl AudioSource for TapSource {
    fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
        let mut samples = [0i16; FRAME_SAMPLES];
        match self.0.read(&mut samples) {
            voice_input::Read::Samples => {
                for (bytes, sample) in frame.as_chunks_mut::<2>().0.iter_mut().zip(samples) {
                    *bytes = sample.to_le_bytes();
                }
                Supply::Frame
            }
            voice_input::Read::Pending => Supply::Pending,
            voice_input::Read::End => Supply::End,
            voice_input::Read::Lost => Supply::Lost,
        }
    }

    #[cfg(feature = "simulated-peripherals")]
    fn discard(&mut self) {
        self.0.restart();
    }

    fn capture(&self) -> Captures {
        match self.0.capture() {
            voice_input::Capture::Waiting => Captures::Waiting,
            voice_input::Capture::Running => Captures::Running,
            voice_input::Capture::Over => Captures::Over,
            voice_input::Capture::Lost => Captures::Lost,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    polarity: Polarity,
    latency_ms: u32,
    stepped: bool,
}

pub fn profile(name: &str) -> Option<Profile> {
    let mut options = name.split(':');
    if options.next() != Some("simulated-ul9") {
        return None;
    }
    let mut profile = Profile {
        polarity: POLARITY,
        latency_ms: SYNTHETIC_LATENCY_MS,
        stepped: false,
    };
    for option in options {
        match option {
            "unverified" => profile.polarity = Polarity::Unverified,
            "stepped" => profile.stepped = true,
            latency => {
                profile.latency_ms = latency.parse().ok().filter(|ms| *ms <= MAX_LATENCY_MS)?;
            }
        }
    }
    Some(profile)
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let failed = |e: io::Error| format!("cannot read {}: {e}", path.display());
    if !fs::metadata(path).map_err(failed)?.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut data))
        .map_err(failed)?;
    if data.len() > limit {
        return Err(format!("{} is larger than {limit} bytes", path.display()));
    }
    Ok(data)
}

fn recording(path: &Path) -> Result<Arc<[i16]>, String> {
    let data = read(path, MAX_SPEECH)?;
    let (samples, rest) = data.as_chunks::<2>();
    if samples.is_empty() || !rest.is_empty() {
        return Err(format!("{} is not 16-bit audio", path.display()));
    }
    Ok(samples.iter().map(|s| i16::from_le_bytes(*s)).collect())
}

fn voice(tap: Tap) -> Voice {
    Voice::with_source(
        Timing::default(),
        Box::new(move |frames| {
            let session = tap.start(frames as usize * FRAME_SAMPLES)?;
            Some(Box::new(TapSource(session)))
        }),
    )
}

pub fn simulated(profile: Profile, options: &Options) -> Result<(Arc<Voice>, Console), String> {
    let detector = match &options.wake_word {
        Some(path) => Some(Detector::load(&read(path, MAX_MODEL)?)?),
        None => None,
    };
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
    let (input, tap) = Input::ul9(
        microphones.switch(),
        profile.polarity,
        0,
        policy(profile.latency_ms),
        Arc::clone(&clock),
    )
    .ok_or("the simulated input refused its microphone or policy")?;
    let report = gate_report(&input);
    let clock_name = if profile.stepped { "stepped" } else { "real" };
    let voice = Arc::new(voice(tap.clone()));
    let listener =
        detector.map(|detector| Listener::new(Arc::clone(&voice), detector, tap.skipped_samples()));
    let listens = match &listener {
        Some(listener) => format!("on, {:?}", listener.phrase()),
        None => "off".into(),
    };
    let capture = Capture {
        voice: Arc::clone(&voice),
        real,
        clock: Arc::clone(&clock),
        stepped,
        microphones,
        input,
        tap,
        listener,
        speech,
        blocks: Blocks::default(),
    };
    let console_voice = Arc::clone(&voice);
    let run = move |input: &mut dyn BufRead| {
        eprintln!("voice: simulated UL9 input, no microphone; commands on stdin: {COMMANDS}");
        eprintln!("{report}");
        eprintln!("input: clock={clock_name}");
        eprintln!("wake: {listens}");
        let (actions, queue) = channel();
        let started = thread::Builder::new()
            .name("capture".into())
            .spawn(move || capture.run(&queue));
        if let Err(e) = started {
            eprintln!("input: cannot start the capture: {e}");
            return;
        }
        console(&console_voice, &clock, &timebase, &actions, input);
    };
    Ok((voice, Box::new(run)))
}

fn gate_report(input: &Input<Switch>) -> String {
    let policy = input.policy();
    let latency = policy
        .profile
        .latency_ms()
        .map_or_else(|| "none".into(), |ms| ms.to_string());
    format!(
        "input: gate profile={} latency_ms={latency} retention_frames={} reference_offset={} max_rate_error_ppm={} proof=none",
        policy.profile.name(),
        input.retention_frames(),
        input.reference_offset(),
        policy.max_rate_error_ppm,
    )
}

#[derive(Default)]
struct Blocks {
    count: u64,
    shortest: usize,
    longest: usize,
    latest_ns: u64,
}

impl Blocks {
    fn add(&mut self, frames: usize) {
        self.shortest = if self.count == 0 {
            frames
        } else {
            self.shortest.min(frames)
        };
        self.longest = self.longest.max(frames);
        self.count += 1;
    }
}

struct Capture {
    voice: Arc<Voice>,
    real: Clock,
    clock: Clock,
    stepped: Option<Arc<AtomicU64>>,
    microphones: Microphones,
    input: Input<Switch>,
    tap: Tap,
    listener: Option<Listener>,
    speech: Vec<Arc<[i16]>>,
    blocks: Blocks,
}

struct Guard(Arc<Voice>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.set_mute(Mute::Unknown);
    }
}

fn mute(state: State) -> Option<Mute> {
    match state {
        State::Open => Some(Mute::Off),
        State::Rearming => None,
        State::Closed(Reason::Gate(Closed::Muted)) => Some(Mute::On),
        State::Closed(_) => Some(Mute::Unknown),
    }
}

impl Capture {
    fn run(mut self, queue: &Receiver<Action>) {
        let _guard = Guard(Arc::clone(&self.voice));
        let mut last = self.input.state();
        loop {
            let mut xrun = false;
            loop {
                match queue.try_recv() {
                    Ok(Action::Xrun) => xrun = true,
                    Ok(action) => self.act(action),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            if xrun {
                self.microphones.lose_frames(LOST_FRAMES);
                let state = self.input.xrun();
                if let Some(listener) = &mut self.listener {
                    listener.clear();
                }
                last = self.follow(last, state);
            }
            let (block, captured) = self.microphones.block();
            self.blocks.add(block[0].len());
            let due = self.microphones.timebase().ns(self.microphones.frame());
            thread::sleep(Duration::from_nanos(due.saturating_sub((self.real)())));
            let late = (self.real)().saturating_sub(due);
            if let Some(now) = &self.stepped {
                now.store(due, Ordering::SeqCst);
            }
            self.blocks.latest_ns = self.blocks.latest_ns.max(late);
            if late >= LATE_NS {
                eprintln!(
                    "input: the capture ran {} ms late at frame {}",
                    late / 1_000_000,
                    self.microphones.frame()
                );
            }
            let (mut released, mut started) = (false, false);
            let now_ns = (self.clock)();
            let state = self.input.block_with(&block, captured, |samples| {
                released = true;
                if let Some(listener) = &mut self.listener {
                    started = listener.hear(samples, captured.mono_ns, now_ns);
                }
            });
            if !released && let Some(listener) = &mut self.listener {
                listener.clear();
            }
            if started {
                eprintln!("input: started at frame {}", self.microphones.frame());
            }
            last = self.follow(last, state);
            self.voice.captured();
        }
    }

    fn follow(&self, last: State, state: State) -> State {
        if state != last {
            if let Some(mute) = mute(state) {
                self.voice.set_mute(mute);
            }
            let frame = self.microphones.frame();
            match state {
                State::Open => eprintln!("input: open at frame {frame}"),
                State::Rearming => eprintln!("input: rearming at frame {frame}"),
                State::Closed(reason) => eprintln!(
                    "input: closed at frame {frame}, {reason}, {} samples dropped so far",
                    self.tap.dropped()
                ),
            }
        }
        state
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Press(ms) => self.press(ms),
            Action::Release => self.release(0),
            Action::Pulse(ms) => {
                self.press(0);
                self.release(ms * FRAMES_PER_MS);
            }
            Action::Xrun => {}
            Action::Gap => self.microphones.lose_frames(LOST_FRAMES),
            Action::Clock => self.microphones.mistime(CLOCK_ERROR_NS),
            Action::Drift(ppm) => self.microphones.drift(ppm),
            Action::Events => self.microphones.switch().lose_events(),
            Action::Unplug => self.microphones.switch().unplug(UNPLUGGED_NS),
            Action::Stall => thread::sleep(STALL),
            Action::Say(number) => self.say(number),
            Action::Report => eprintln!(
                "input: {} blocks of {} to {} frames, at most {} ms late, at frame {}",
                self.blocks.count,
                self.blocks.shortest,
                self.blocks.longest,
                self.blocks.latest_ns / 1_000_000,
                self.microphones.frame()
            ),
        }
    }

    fn press(&mut self, ms: u64) {
        let (at, reported) = self.microphones.press(ms * FRAMES_PER_MS);
        eprintln!(
            "input: pressed at frame {at}, reported at frame {reported}, {} frames sent before",
            self.voice.status().sent
        );
    }

    fn say(&mut self, number: usize) {
        let recording = number.checked_sub(1).and_then(|i| self.speech.get(i));
        let Some(speech) = recording else {
            eprintln!("input: no recording {number}");
            return;
        };
        let (from, to) = self.microphones.say(Arc::clone(speech));
        eprintln!("input: speaking from frame {from} to frame {to}");
    }

    fn release(&mut self, after: u64) {
        if let Some(at) = self.microphones.release(after) {
            eprintln!("input: released at frame {at}");
        }
    }
}

fn parse(line: &str) -> Option<Command> {
    let ms = |text: &str| text.parse().ok().filter(|ms| *ms <= MAX_MS);
    let words: Vec<_> = line.split_whitespace().collect();
    let action = match words[..] {
        ["start", frames] => return frames.parse().ok().map(Command::Start),
        ["stop"] => return Some(Command::Stop),
        ["press", latency] => Action::Press(ms(latency)?),
        ["release"] => Action::Release,
        ["pulse", length] => Action::Pulse(ms(length)?),
        ["xrun"] => Action::Xrun,
        ["gap"] => Action::Gap,
        ["clock"] => Action::Clock,
        ["drift", ppm] => Action::Drift(
            ppm.parse()
                .ok()
                .filter(|ppm: &i32| ppm.unsigned_abs() <= MAX_DRIFT_PPM as u32)?,
        ),
        ["events"] => Action::Events,
        ["unplug"] => Action::Unplug,
        ["stall"] => Action::Stall,
        ["say", number] => Action::Say(number.parse().ok()?),
        ["status"] => Action::Report,
        _ => return None,
    };
    Some(Command::Simulate(action))
}

fn console(
    voice: &Voice,
    clock: &Clock,
    timebase: &Timebase,
    actions: &Sender<Action>,
    input: &mut dyn BufRead,
) {
    loop {
        let mut line = Vec::new();
        match input.take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(1..) if line.last() == Some(&b'\n') => {}
            _ => break,
        }
        match parse(&String::from_utf8_lossy(&line)) {
            Some(Command::Start(frames)) => {
                let frame = timebase.frame((clock)());
                match voice.start(frames) {
                    Ok(()) => eprintln!("input: started at frame {frame}"),
                    Err(reason) => {
                        eprintln!("voice: refused, {reason}");
                        continue;
                    }
                }
            }
            Some(Command::Stop) => voice.stop(),
            Some(Command::Simulate(action)) => {
                if actions.send(action).is_err() {
                    break;
                }
            }
            None => {
                eprintln!("voice: refused, use {COMMANDS}");
                continue;
            }
        }
        eprintln!("voice: {}", voice.status());
    }
    voice.set_mute(Mute::Unknown);
    eprintln!("voice: console closed; the input is closed");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_simulated_inputs_exist() {
        for (name, polarity, latency_ms, stepped) in [
            ("simulated-ul9", POLARITY, 250, false),
            ("simulated-ul9:150", POLARITY, 150, false),
            ("simulated-ul9:stepped", POLARITY, 250, true),
            ("simulated-ul9:333:stepped", POLARITY, 333, true),
            ("simulated-ul9:unverified", Polarity::Unverified, 250, false),
        ] {
            let expected = Profile {
                polarity,
                latency_ms,
                stepped,
            };
            assert_eq!(profile(name), Some(expected));
        }
        for name in [
            "",
            "ul9",
            "mic",
            "/dev/input/event0",
            "simulated-ul9:",
            "simulated-ul9:1001",
            "simulated-ul9:live",
            "simulated-ul9150",
        ] {
            assert_eq!(profile(name), None);
        }
    }

    #[test]
    fn the_console_cannot_unmute() {
        for line in [
            "mute off",
            "mute on",
            "open",
            "press 1001",
            "press",
            "drift 2001",
            "drift",
            "start",
            "say",
            "say word.pcm",
            "wake",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
        assert_eq!(
            parse("press 105\n"),
            Some(Command::Simulate(Action::Press(105)))
        );
        assert_eq!(
            parse("drift -400"),
            Some(Command::Simulate(Action::Drift(-400)))
        );
        assert_eq!(parse("say 2"), Some(Command::Simulate(Action::Say(2))));
        assert_eq!(parse("start 5"), Some(Command::Start(5)));
    }

    #[test]
    fn the_report_names_the_profile_and_no_proof() {
        for (latency_ms, retention, offset) in [(250, 33_612, 5602), (70, 16_326, 2721)] {
            let microphones = Microphones::new(Arc::new(|| START_NS), 1);
            let (input, _) = Input::ul9(
                microphones.switch(),
                POLARITY,
                0,
                policy(latency_ms),
                Arc::new(|| START_NS),
            )
            .unwrap();
            assert_eq!(
                gate_report(&input),
                format!(
                    "input: gate profile=synthetic latency_ms={latency_ms} retention_frames={retention} reference_offset={offset} max_rate_error_ppm=500 proof=none"
                )
            );
        }
    }

    #[test]
    fn only_an_open_input_unmutes() {
        assert_eq!(mute(State::Open), Some(Mute::Off));
        assert_eq!(mute(State::Rearming), None);
        assert_eq!(
            mute(State::Closed(Reason::Gate(Closed::Muted))),
            Some(Mute::On)
        );
        for reason in [
            Reason::Gate(Closed::Settling),
            Reason::Gate(Closed::RateUnqualified),
            Reason::Gate(Closed::Unproven),
            Reason::Gate(Closed::Xrun),
            Reason::Malformed,
            Reason::Clock,
            Reason::Overflow,
        ] {
            assert_eq!(mute(State::Closed(reason)), Some(Mute::Unknown));
        }
    }

    #[test]
    fn a_source_gives_whole_frames_until_the_press() {
        let now = Arc::new(AtomicU64::new(START_NS));
        let read = Arc::clone(&now);
        let clock: Clock = Arc::new(move || read.load(Ordering::SeqCst));
        let mut microphones = Microphones::new(Arc::clone(&clock), 7);
        let (mut input, tap) = Input::ul9(
            microphones.switch(),
            POLARITY,
            0,
            policy(SYNTHETIC_LATENCY_MS),
            clock,
        )
        .unwrap();
        let mut step = |microphones: &mut Microphones| {
            let (block, captured) = microphones.block();
            now.store(captured.mono_ns, Ordering::SeqCst);
            input.block(&block, captured)
        };
        while step(&mut microphones) != State::Open {}
        let mut source = TapSource(tap.start(FRAME_SAMPLES * 20).unwrap());
        let mut frame = [0; FRAME_BYTES];
        let mut frames = 0;
        while frames < 10 {
            match source.read(&mut frame) {
                Supply::Frame => frames += 1,
                read => assert_eq!(read, Supply::Pending),
            }
            step(&mut microphones);
        }
        microphones.press(0);
        while step(&mut microphones) == State::Open {}
        assert_eq!(source.read(&mut frame), Supply::Lost);
    }
}
