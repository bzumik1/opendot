use crate::{
    Console,
    voice::{AudioSource, FRAME_BYTES, FRAME_SAMPLES, Mute, Supply, Timing, Voice},
};
use micprobe::mute::Closed;
use std::{
    io::{self, BufRead, Read},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};
use voice_input::{
    Clock, Input, Polarity, Reason, Session, State, Tap,
    simulation::{Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, Switch, frame_at, policy},
};

const COMMANDS: &str = "start FRAMES, stop, status, press LATENCY_MS, release, pulse MS, xrun, gap, clock, events, unplug, stall";
const MAX_LINE: u64 = 64;
const SEED: u64 = 0x9E37_79B9;
const FRAMES_PER_MS: u64 = 96;
const MAX_MS: u64 = 1000;
const LOST_FRAMES: u64 = 4800;
const CLOCK_ERROR_NS: u64 = 40_000_000;
const UNPLUGGED_NS: u64 = 400_000_000;
const LATE_NS: u64 = 50_000_000;
const STALL: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Press(u64),
    Release,
    Pulse(u64),
    Xrun,
    Gap,
    Clock,
    Events,
    Unplug,
    Stall,
    Report,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Start(u32),
    Stop,
    Simulate(Action),
}

struct TapSource(Session);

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    polarity: Polarity,
    latency_ms: u32,
}

pub fn profile(name: &str) -> Option<Profile> {
    let (polarity, latency_ms) = match name.strip_prefix("simulated-ul9")? {
        "" => (POLARITY, SYNTHETIC_LATENCY_MS),
        ":unverified" => (Polarity::Unverified, SYNTHETIC_LATENCY_MS),
        latency => (
            POLARITY,
            latency
                .strip_prefix(':')?
                .parse()
                .ok()
                .filter(|ms| u64::from(*ms) <= MAX_MS)?,
        ),
    };
    Some(Profile {
        polarity,
        latency_ms,
    })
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

pub fn simulated(profile: Profile) -> Result<(Arc<Voice>, Console), String> {
    let epoch = Instant::now();
    let clock: Clock = Arc::new(move || START_NS + epoch.elapsed().as_nanos() as u64);
    let microphones = Microphones::new(Arc::clone(&clock), SEED);
    let policy = policy(profile.latency_ms);
    let (input, tap) = Input::ul9(
        microphones.switch(),
        profile.polarity,
        0,
        policy,
        Arc::clone(&clock),
    )
    .ok_or("the simulated input refused its microphone or policy")?;
    let voice = Arc::new(voice(tap.clone()));
    let capture = Capture {
        voice: Arc::clone(&voice),
        clock: Arc::clone(&clock),
        microphones,
        input,
        tap,
        blocks: Blocks::default(),
    };
    let console_voice = Arc::clone(&voice);
    let run = move || {
        eprintln!("voice: simulated UL9 input, no microphone; commands on stdin: {COMMANDS}");
        eprintln!(
            "input: synthetic switch profile of {} ms, not a hardware measurement; retention {} frames",
            profile.latency_ms,
            policy.retention()
        );
        let (actions, queue) = channel();
        let started = thread::Builder::new()
            .name("capture".into())
            .spawn(move || capture.run(&queue));
        if let Err(e) = started {
            eprintln!("input: cannot start the capture: {e}");
            return;
        }
        console(&console_voice, &clock, &actions, &mut io::stdin().lock());
    };
    Ok((voice, Box::new(run)))
}

#[derive(Default)]
struct Blocks {
    count: u64,
    shortest: usize,
    longest: usize,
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
    clock: Clock,
    microphones: Microphones,
    input: Input<Switch>,
    tap: Tap,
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
                last = self.follow(last, state);
            }
            let (block, captured) = self.microphones.block();
            self.blocks.add(block[0].len());
            let left = captured.mono_ns.saturating_sub((self.clock)());
            thread::sleep(Duration::from_nanos(left));
            let late = (self.clock)().saturating_sub(captured.mono_ns);
            if late >= LATE_NS {
                eprintln!(
                    "input: the capture ran {} ms late at frame {}",
                    late / 1_000_000,
                    self.microphones.frame()
                );
            }
            let state = self.input.block(&block, captured);
            last = self.follow(last, state);
        }
    }

    fn follow(&self, last: State, state: State) -> State {
        if state != last {
            let frame = self.microphones.frame();
            match state {
                State::Open => eprintln!("input: open at frame {frame}"),
                State::Rearming => eprintln!("input: rearming at frame {frame}"),
                State::Closed(reason) => eprintln!(
                    "input: closed at frame {frame}, {reason}, {} samples dropped so far",
                    self.tap.dropped()
                ),
            }
            if let Some(mute) = mute(state) {
                self.voice.set_mute(mute);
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
            Action::Events => self.microphones.switch().lose_events(),
            Action::Unplug => self.microphones.switch().unplug(UNPLUGGED_NS),
            Action::Stall => thread::sleep(STALL),
            Action::Report => eprintln!(
                "input: {} blocks of {} to {} frames, at frame {}",
                self.blocks.count,
                self.blocks.shortest,
                self.blocks.longest,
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
        ["events"] => Action::Events,
        ["unplug"] => Action::Unplug,
        ["stall"] => Action::Stall,
        ["status"] => Action::Report,
        _ => return None,
    };
    Some(Command::Simulate(action))
}

fn console(voice: &Voice, clock: &Clock, actions: &Sender<Action>, input: &mut dyn BufRead) {
    loop {
        let mut line = Vec::new();
        match input.take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(1..) if line.last() == Some(&b'\n') => {}
            _ => break,
        }
        match parse(&String::from_utf8_lossy(&line)) {
            Some(Command::Start(frames)) => {
                let frame = frame_at((clock)());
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
    use std::sync::atomic::{AtomicU64, Ordering};
    use voice_input::simulation::frame_ns;

    #[test]
    fn only_simulated_inputs_exist() {
        for (name, polarity, latency_ms) in [
            ("simulated-ul9", POLARITY, 110),
            ("simulated-ul9:150", POLARITY, 150),
            ("simulated-ul9:unverified", Polarity::Unverified, 110),
        ] {
            let expected = Profile {
                polarity,
                latency_ms,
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
            "start",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
        assert_eq!(
            parse("press 105\n"),
            Some(Command::Simulate(Action::Press(105)))
        );
        assert_eq!(parse("start 5"), Some(Command::Start(5)));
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
            now.store(frame_ns(microphones.frame()), Ordering::SeqCst);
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
