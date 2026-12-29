use crate::{
    Console, Options, stop_word,
    tap_voice::{read, voice},
    voice::{Mute, SAMPLE_RATE, Voice},
    wake::Listener,
};
use micprobe::frame::{Capture as Planar, UL9_RATE};
use std::{
    hint::black_box,
    io::{BufRead, Read},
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
    Captured, Clock, Input, MAX_LATENCY_MS, Polarity, State, Tap,
    capture::Fault as CaptureFault,
    simulation::{Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, Switch, Timebase, policy},
};
use wake_word::{Detector, MAX_MODEL};

mod satellite;
pub use satellite::simulated_satellite;

const COMMANDS: &str = "start FRAMES, stop, status, press LATENCY_MS, release, pulse MS, xrun, gap, clock, drift PPM, events, unplug, stall, say RECORDING, timers, dismiss, stop-word";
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
    Simulate(Action),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    polarity: Polarity,
    latency_ms: u32,
    age50: bool,
    stepped: bool,
}

pub fn profile(name: &str) -> Option<Profile> {
    profile_of(name, "simulated-ul9")
}

pub fn satellite_profile(name: &str) -> Option<Profile> {
    profile_of(name, "simulated-satellite")
}

fn profile_of(name: &str, head: &str) -> Option<Profile> {
    let mut options = name.split(':');
    if options.next() != Some(head) {
        return None;
    }
    let mut profile = Profile {
        polarity: POLARITY,
        latency_ms: SYNTHETIC_LATENCY_MS,
        age50: false,
        stepped: false,
    };
    for option in options {
        match option {
            "unverified" => profile.polarity = Polarity::Unverified,
            "age50" => profile.age50 = true,
            "stepped" => profile.stepped = true,
            latency => {
                profile.latency_ms = latency.parse().ok().filter(|ms| *ms <= MAX_LATENCY_MS)?;
            }
        }
    }
    Some(profile)
}

fn recording(path: &Path) -> Result<Arc<[i16]>, String> {
    let data = read(path, MAX_SPEECH)?;
    let (samples, rest) = data.as_chunks::<2>();
    if samples.is_empty() || !rest.is_empty() {
        return Err(format!("{} is not 16-bit audio", path.display()));
    }
    Ok(samples.iter().map(|s| i16::from_le_bytes(*s)).collect())
}

struct Built {
    voice: Arc<Voice>,
    capture: Capture,
    timebase: Timebase,
    clock: Clock,
    report: String,
    clock_name: &'static str,
    listens: String,
}

fn build(profile: Profile, options: &Options) -> Result<Built, String> {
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
    let mut gate = policy(profile.latency_ms);
    if profile.age50 {
        gate.max_reading_age = (UL9_RATE / 20) as usize;
    }
    let (input, tap) = Input::ul9(
        microphones.switch(),
        profile.polarity,
        0,
        gate,
        Arc::clone(&clock),
    )
    .ok_or("the simulated input refused its microphone or policy")?;
    let report = gate_report(&input);
    let clock_name = if profile.stepped { "stepped" } else { "real" };
    let voice = Arc::new(voice(tap.clone()));
    let listener =
        detector.map(|detector| Listener::new(Arc::clone(&voice), detector, tap.clone()));
    let stop = options
        .stop
        .take()
        .map(|parts| stop_word::Listener::new(Arc::clone(&voice), parts));
    let listens = match &listener {
        Some(listener) => format!("on, {:?}", listener.phrase()),
        None => "off".into(),
    };
    let seen = input.state();
    let capture = Capture {
        voice: Arc::clone(&voice),
        real,
        clock: Arc::clone(&clock),
        stepped,
        microphones,
        input,
        seen,
        tap,
        listener,
        stop,
        speech,
        blocks: Blocks::default(),
    };
    Ok(Built {
        voice,
        capture,
        timebase,
        clock,
        report,
        clock_name,
        listens,
    })
}

pub fn simulated(profile: Profile, options: &Options) -> Result<(Arc<Voice>, Console), String> {
    let Built {
        voice,
        capture,
        timebase,
        clock,
        report,
        clock_name,
        listens,
    } = build(profile, options)?;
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
        console(
            &console_voice,
            &clock,
            &timebase,
            &actions,
            input,
            &mut |_| false,
        );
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
    seen: State,
    tap: Tap,
    listener: Option<Listener>,
    stop: Option<stop_word::Listener>,
    speech: Vec<Arc<[i16]>>,
    blocks: Blocks,
}

struct Period(Vec<u8>);

impl Period {
    fn new(block: Vec<Vec<i32>>) -> Self {
        let mut planar = Planar {
            rate: UL9_RATE,
            channels: block,
        };
        let bytes = planar.to_s32le();
        for channel in &mut planar.channels {
            channel.fill(0);
            black_box(&*channel);
        }
        Self(bytes)
    }
}

impl Drop for Period {
    fn drop(&mut self) {
        self.0.fill(0);
        black_box(&self.0);
    }
}

struct Guard(Arc<Voice>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.set_mute(Mute::Unknown);
    }
}

impl Capture {
    fn run(mut self, queue: &Receiver<Action>) {
        let _guard = Guard(Arc::clone(&self.voice));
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
                self.capture_fault(CaptureFault::Xrun);
            }
            let (period, captured, due) = self.generate();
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
            self.deliver(&period.0, captured);
        }
    }

    fn capture_fault(&mut self, fault: CaptureFault) {
        let state = match fault {
            CaptureFault::Xrun => self.input.xrun(),
            _ => self.input.fault(),
        };
        self.follow(state);
    }

    fn generate(&mut self) -> (Period, Captured, u64) {
        let (block, captured) = self.microphones.block();
        self.blocks.add(block[0].len());
        let due = self.microphones.timebase().ns(self.microphones.frame());
        (Period::new(block), captured, due)
    }

    fn deliver(&mut self, bytes: &[u8], captured: Captured) -> State {
        let mut started = false;
        let clock = &self.clock;
        let end_ns = captured.mono_ns.saturating_sub(captured.uncertainty_ns);
        let state = self.input.period_with(bytes, captured, |samples| {
            if let Some(listener) = &mut self.listener {
                started = listener.hear(samples, end_ns, || clock());
            }
            if let Some(stop) = &mut self.stop {
                stop.hear(&self.tap, samples, end_ns, || clock());
            }
        });
        if started {
            eprintln!("input: started at frame {}", self.microphones.frame());
        }
        self.follow(state);
        state
    }

    fn follow(&mut self, state: State) {
        crate::tap_voice::update(&self.voice, self.listener.as_mut(), self.seen, state);
        if let Some(stop) = &mut self.stop {
            stop.after(state, &self.tap);
        }
        if state != self.seen {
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
        self.seen = state;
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
    extra: &mut dyn FnMut(&str) -> bool,
) {
    loop {
        let mut line = Vec::new();
        match input.take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(1..) if line.last() == Some(&b'\n') => {}
            _ => break,
        }
        let text = String::from_utf8_lossy(&line);
        if matches!(text.trim(), "stop" | "timers" | "dismiss" | "stop-word") {
            voice.run_line(&text);
            continue;
        }
        if extra(&text) {
            eprintln!("voice: {}", voice.status());
            continue;
        }
        match parse(&text) {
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
    use crate::{
        api::tests::{noise_config, start},
        proto::Message,
        voice::{
            AUDIO, MAX_FRAMES, RUN_REQUEST, Refused, SUBSCRIBE_REQUEST, Synthetic,
            tests::{
                accept, audio, connect, end_run, expect_silence, subscribe as subscribe_client,
                wait_phase,
            },
        },
    };
    use crate::{
        tap_voice::{TapSource, mute},
        voice::{AudioSource, Capture as Captures, FRAME_BYTES, FRAME_SAMPLES, Supply, Timing},
    };
    use micprobe::mute::Closed;
    use std::{env, path::PathBuf};
    use voice_input::Reason;
    use voice_input::{MAX_PERIOD_BYTES, MAX_PERIOD_FRAMES, Read as Pulled, Session};

    const HOLD: u64 = 250 * FRAMES_PER_MS;
    const LOUD: i16 = 16_000;

    fn stepped() -> Profile {
        profile("simulated-ul9:stepped").unwrap()
    }

    fn options(wake_word: Option<PathBuf>) -> Options {
        Options {
            wake_word,
            speech: Vec::new(),
            ..Options::default()
        }
    }

    fn subscribe(voice: &Voice) -> crate::voice::Link<'_> {
        let link = voice.attach().unwrap();
        let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
        link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
        link
    }

    fn step(capture: &mut Capture) -> State {
        let (period, captured, due) = capture.generate();
        capture
            .stepped
            .as_ref()
            .unwrap()
            .store(due, Ordering::SeqCst);
        capture.deliver(&period.0, captured)
    }

    fn steps(capture: &mut Capture, frames: u64) {
        let until = capture.microphones.frame() + frames;
        while capture.microphones.frame() < until {
            step(capture);
        }
    }

    fn open(capture: &mut Capture) -> u64 {
        let from = capture.microphones.frame();
        while step(capture) != State::Open {
            assert!(capture.microphones.frame() < from + 20 * HOLD);
        }
        capture.microphones.frame() - from
    }

    fn drain(session: &mut Session, out: &mut Vec<i16>) -> Pulled {
        let mut chunk = [0; 32];
        loop {
            match session.read(&mut chunk) {
                Pulled::Samples => out.extend(chunk),
                read => return read,
            }
        }
    }

    fn peak(samples: &[i16]) -> i16 {
        samples
            .iter()
            .map(|s| s.saturating_abs())
            .max()
            .unwrap_or(0)
    }

    fn malformed(capture: &mut Capture, how: &str) -> State {
        let (block, captured) = if how == "oversized" {
            capture.microphones.block_of(MAX_PERIOD_FRAMES as u64 + 1)
        } else {
            capture.microphones.block()
        };
        capture
            .stepped
            .as_ref()
            .unwrap()
            .store(captured.mono_ns, Ordering::SeqCst);
        let period = Period::new(block);
        let bytes = &period.0;
        match how {
            "empty" => capture.deliver(&[], captured),
            "cut frame" => capture.deliver(&bytes[..bytes.len() - 1], captured),
            "stray byte" => capture.deliver(&[bytes.as_slice(), &[0]].concat(), captured),
            "oversized" => {
                assert!(bytes.len() > MAX_PERIOD_BYTES);
                capture.deliver(bytes, captured)
            }
            _ => unreachable!("{how}"),
        }
    }

    const KINDS: [&str; 4] = ["empty", "cut frame", "stray byte", "oversized"];

    fn restart_offsets(
        ends: &[u64],
        first: usize,
        (before, after): (u64, u64),
        stride: usize,
        reference_offset: usize,
        skipped: impl Fn(u64) -> usize,
    ) -> Vec<std::ops::RangeInclusive<usize>> {
        let offset = |index: usize, end: u64, start: u64| {
            (index + 1) * stride + skipped(end - start) - reference_offset
        };
        let mut latest = 0;
        let mut ranges = Vec::new();
        for (index, &end) in ends.iter().enumerate().skip(first) {
            let from = before.max(latest);
            if end > from && from <= after {
                let until = after.min(end - 1);
                ranges.push(offset(index, end, from)..=offset(index, end, until));
            }
            latest = latest.max(end);
        }
        ranges.sort_by_key(|range| *range.start());
        let mut merged: Vec<std::ops::RangeInclusive<usize>> = Vec::new();
        for range in ranges {
            match merged.last_mut() {
                Some(last) if *range.start() <= last.end() + 1 => {
                    *last = *last.start()..=*last.end().max(range.end());
                }
                _ => merged.push(range),
            }
        }
        merged
    }

    #[test]
    fn the_console_keeps_the_voice_commands_from_the_simulation() {
        let Built {
            voice,
            timebase,
            clock,
            ..
        } = build(stepped(), &options(None)).unwrap();
        let (actions, _queue) = channel();
        let mut passed = Vec::new();
        let mut input = "stop\ntimers\ndismiss\nstop-word\nother\n".as_bytes();
        console(
            &voice,
            &clock,
            &timebase,
            &actions,
            &mut input,
            &mut |line| {
                passed.push(line.trim().to_string());
                true
            },
        );
        assert_eq!(passed, ["other"]);
    }

    #[cfg(feature = "announce")]
    #[test]
    fn stop_and_dismiss_on_the_console_both_silence_a_timer() {
        let Built {
            voice,
            timebase,
            clock,
            ..
        } = build(stepped(), &options(None)).unwrap();
        let (timers, _) = crate::timers::tests::service(crate::timers::RING_LIMIT);
        assert!(voice.set_timers(Arc::clone(&timers)));
        let (actions, _queue) = channel();
        for line in ["stop\n", "dismiss\n"] {
            let payload = crate::timers::tests::message(3, line.trim(), "", 0, 0, false);
            timers.receive(crate::timers::decode(&payload).unwrap().unwrap());
            assert!(timers.describe().contains("1 ringing"));
            let mut input = line.as_bytes();
            console(&voice, &clock, &timebase, &actions, &mut input, &mut |_| {
                false
            });
            assert!(timers.describe().contains("0 ringing"), "{line}");
        }
        timers.close();
    }

    #[test]
    fn restart_offsets_cover_every_start_in_the_bracket() {
        const STRIDE: usize = 320;
        const LEAD: usize = 40;
        let Built { capture, .. } = build(stepped(), &options(None)).unwrap();
        let reference_offset = capture.input.reference_offset();
        let skipped = |since| capture.tap.skipped_samples_since(since);
        let padded = |ends: &[u64]| [&[0; LEAD][..], ends].concat();
        let offsets = |ends: &[u64], first: usize, bracket| {
            let ends = padded(ends);
            restart_offsets(
                &ends,
                LEAD + first,
                bracket,
                STRIDE,
                reference_offset,
                skipped,
            )
        };
        let cases: [(&[u64], usize, (u64, u64)); 12] = [
            (
                &[15_000_000, 35_000_000, 55_000_000],
                0,
                (14_980_000, 15_020_000),
            ),
            (&[15_000_000, 40_000_000], 0, (14_999_999, 15_000_000)),
            (&[15_000_000, 35_200_000], 0, (14_900_000, 15_100_000)),
            (&[15_000_000, 75_000_000], 0, (14_990_000, 15_010_000)),
            (&[15_000_000, 35_000_000], 0, (20_000_000, 20_050_000)),
            (
                &[15_000_000, 14_000_000, 14_500_000, 15_030_000],
                0,
                (14_990_000, 15_040_000),
            ),
            (
                &[15_030_000, 15_000_000, 15_060_000],
                0,
                (14_990_000, 15_070_000),
            ),
            (
                &[15_000_000, 15_020_000, 15_010_000, 15_040_000],
                0,
                (14_990_000, 15_050_000),
            ),
            (
                &[15_000_000, 15_000_000, 15_050_000],
                0,
                (14_990_000, 15_060_000),
            ),
            (
                &[15_000_000, 40_000_000, 60_000_000],
                1,
                (14_999_000, 15_001_000),
            ),
            (&[15_000_000, 15_020_000], 0, (15_020_000, 15_030_000)),
            (&[15_000_000, 15_020_000], 0, (0, 0)),
        ];
        for (ends, first, (before, after)) in cases {
            let ranges = offsets(ends, first, (before, after));
            assert!(
                ranges
                    .windows(2)
                    .all(|pair| pair[0].end() + 1 < *pair[1].start()),
                "{ranges:?}"
            );
            let all = padded(ends);
            let expected: std::collections::BTreeSet<usize> = (before..=after)
                .filter_map(|start| {
                    let (index, &end) = all
                        .iter()
                        .enumerate()
                        .skip(LEAD + first)
                        .find(|&(_, &end)| end > start)?;
                    Some((index + 1) * STRIDE + skipped(end - start) - reference_offset)
                })
                .collect();
            let found: std::collections::BTreeSet<usize> =
                ranges.iter().flat_map(|range| range.clone()).collect();
            assert_eq!(found, expected, "{ends:?} first={first} {before}..={after}");
        }
        let ends = [15_000_000, 40_000_000];
        let at = |start| *offsets(&ends, 0, (start, start))[0].start();
        assert!(at(15_000_000) < at(14_999_999));
        assert_eq!(offsets(&ends, 0, (14_999_999, 15_000_000)).len(), 2);
        assert_eq!(
            offsets(&[15_000_000, 35_200_000], 0, (14_900_000, 15_100_000)).len(),
            1
        );
        assert!(offsets(&[15_000_000], 0, (15_000_000, 15_050_000)).is_empty());
        assert!(offsets(&[15_000_000, 40_000_000], 2, (14_000_000, 16_000_000)).is_empty());
    }

    #[cfg(all(opendot_aloop, feature = "announce", feature = "simulated-peripherals"))]
    mod ring_wake {
        include!("voice_input/ring_wake.rs");
    }

    #[cfg(all(opendot_aloop, feature = "announce", feature = "simulated-peripherals"))]
    mod ring_interrupt {
        include!("voice_input/ring_interrupt.rs");
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    fn aborted_client(
        mut client: crate::api::tests::NoiseClient,
    ) -> thread::JoinHandle<(crate::api::tests::NoiseClient, Vec<Vec<u8>>)> {
        thread::spawn(move || {
            let mut received = Vec::new();
            loop {
                let (kind, payload) = client.receive().unwrap();
                match kind {
                    AUDIO => {
                        received.push(audio(&payload).expect("an aborted run has no end marker"))
                    }
                    RUN_REQUEST => {
                        assert!(payload.is_empty());
                        break;
                    }
                    _ => panic!("unexpected packet {kind}"),
                }
            }
            (client, received)
        })
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    #[test]
    #[ignore = "only in an isolated ARM64 snd-aloop guest"]
    fn encrypted_ul9_timed_gate() {
        timed_interruption(TimedStop::EventsLost, false);
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    #[test]
    #[ignore = "only in an isolated ARM64 snd-aloop guest with the Okay Nabu model and synthetic speech"]
    fn encrypted_ul9_timed_wake() {
        timed_interruption(TimedStop::EventsLost, true);
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    #[test]
    #[ignore = "only in an isolated ARM64 snd-aloop guest"]
    fn encrypted_ul9_timed_mute() {
        timed_interruption(TimedStop::DelayedMute, false);
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum TimedStop {
        EventsLost,
        DelayedMute,
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    fn timed_interruption(stop: TimedStop, wake: bool) {
        use crate::encrypted_loop::{monotonic, timed_stream};
        const PERIOD: usize = 1920;
        const BYTES: usize = PERIOD * voice_input::FRAME_BYTES;
        const PRESS: usize = 39;
        const LATENCY_NS: u64 = 250_000_000;
        let count = if wake { 89 } else { 52 };
        let (reason, mute, refusal) = match stop {
            TimedStop::EventsLost => (
                Reason::Switch(micprobe::mute_sensor::Status::EventsLost),
                Mute::Unknown,
                Refused::MuteUnknown,
            ),
            TimedStop::DelayedMute => (Reason::Gate(Closed::Muted), Mute::On, Refused::Muted),
        };
        let clock = monotonic();
        let microphones = Microphones::new(clock.clone(), SEED);
        let (input, tap) = Input::ul9(
            microphones.switch(),
            POLARITY,
            0,
            policy(250),
            clock.clone(),
        )
        .unwrap();
        let voice = Arc::new(voice(tap.clone()));
        let mut capture = Capture {
            voice: voice.clone(),
            real: clock.clone(),
            clock,
            stepped: None,
            microphones,
            seen: input.state(),
            input,
            tap,
            listener: None,
            stop: None,
            speech: Vec::new(),
            blocks: Blocks::default(),
        };
        let mut config = noise_config();
        config.voice = Some(voice.clone());
        let mut client = connect(start(config));
        subscribe_client(&mut client, 4);
        let (source, word_end, command_end) = if wake {
            let model = PathBuf::from(env::var_os("OPENDOT_WAKE_WORD_MODEL").unwrap());
            let detector = Detector::load(&read(&model, MAX_MODEL).unwrap()).unwrap();
            assert_eq!(detector.known().phrase, "Okay Nabu");
            capture.listener = Some(Listener::new(voice.clone(), detector, capture.tap.clone()));
            let speech = PathBuf::from(env::var_os("OPENDOT_WAKE_WORD_SPEECH").unwrap());
            let command = PathBuf::from(env::var_os("OPENDOT_WAKE_WORD_COMMAND").unwrap());
            ul9::wake_source(&recording(&speech).unwrap(), &recording(&command).unwrap())
        } else {
            (ul9::source(), 0, 0)
        };
        let mut raw = Vec::with_capacity(count * BYTES);
        let mut buffer = vec![0; BYTES];
        let mut ends = Vec::with_capacity(count);
        let mut press: Option<u64> = None;
        let mut safe_periods = 0;
        let (peer, before, after) = timed_stream(&source, |read| {
            for _ in 0..1100 {
                let end = read(&mut buffer);
                capture.microphones.lose_frames(PERIOD as u64);
                if capture.deliver(&buffer, end) == State::Open {
                    break;
                }
            }
            assert_eq!(capture.input.state(), State::Open);
            let before = if wake {
                assert_eq!(voice.status().run, 0);
                let mut started = None;
                for _ in 0..400 {
                    let end = read(&mut buffer);
                    capture.microphones.lose_frames(PERIOD as u64);
                    let before = (capture.clock)();
                    assert_eq!(capture.deliver(&buffer, end), State::Open);
                    if voice.status().run != 0 {
                        started = Some(before);
                        break;
                    }
                }
                started.expect("no wake request in two cycles")
            } else {
                let before = (capture.clock)();
                voice.start(MAX_FRAMES).unwrap();
                before
            };
            let after = (capture.clock)();
            if wake {
                let settings = Message::default().float(3, 1.0).into_bytes();
                let request = Message::default()
                    .bool(1, true)
                    .uint(3, 1)
                    .bytes(4, &settings)
                    .string(5, "Okay Nabu")
                    .into_bytes();
                assert_eq!(client.expect(RUN_REQUEST), request);
                client.send(crate::voice::RUN_RESPONSE as u16, &[]);
            } else {
                accept(&mut client);
            }
            let peer = aborted_client(client);
            let mut closed = false;
            let mut latest = Vec::with_capacity(count);
            for n in 1..=count + 4 {
                if stop == TimedStop::EventsLost && n == count + 1 {
                    capture.act(Action::Events);
                }
                if n == PRESS + 12
                    && let Some(at) = press
                {
                    let until = at + LATENCY_NS + 5_000_000;
                    thread::sleep(Duration::from_nanos(
                        until.saturating_sub((capture.clock)()),
                    ));
                }
                let end = read(&mut buffer);
                capture.microphones.lose_frames(PERIOD as u64);
                let poll = (capture.clock)();
                let state = capture.deliver(&buffer, end);
                if state != State::Open {
                    let expected = if closed && stop == TimedStop::EventsLost {
                        Reason::Gate(Closed::Settling)
                    } else {
                        reason
                    };
                    assert_eq!(state, State::Closed(expected));
                    assert_eq!(voice.status().mute, mute);
                    if !closed {
                        match stop {
                            TimedStop::EventsLost => assert_eq!(n, count + 1),
                            TimedStop::DelayedMute => {
                                assert!((capture.clock)() >= press.unwrap() + LATENCY_NS)
                            }
                        }
                        closed = true;
                    }
                    continue;
                }
                assert!(!closed);
                if let Some(at) = press {
                    assert!(poll < at + LATENCY_NS);
                }
                ends.push(end.mono_ns - end.uncertainty_ns);
                latest.push(end.mono_ns + end.uncertainty_ns);
                raw.extend_from_slice(&buffer);
                if n <= 17 {
                    assert_eq!(voice.status().sent, 0);
                }
                if n == PRESS && stop == TimedStop::DelayedMute {
                    let at = (capture.clock)();
                    capture
                        .microphones
                        .switch()
                        .schedule_edge(at + LATENCY_NS, true);
                    press = Some(at);
                    safe_periods = latest.iter().take_while(|&&t| t <= at).count();
                }
                if n == PRESS || n == count {
                    assert_eq!(voice.status().phase, "streaming");
                    assert!(voice.status().sent >= 10);
                    assert_eq!(capture.tap.dropped(), 0);
                }
                if n == 31 {
                    thread::sleep(Duration::from_nanos(
                        (end.mono_ns + 50_000_000).saturating_sub((capture.clock)()),
                    ));
                }
            }
            assert!(closed);
            (peer, before, after)
        });
        let (mut client, frames) = peer.join().unwrap();
        let received = frames.len();
        assert_eq!(received, voice.status().sent as usize);
        let dropped = capture.tap.dropped() as usize;
        let first = source
            .as_chunks::<{ voice_input::FRAME_BYTES }>()
            .0
            .iter()
            .position(|frame| frame == &raw[..voice_input::FRAME_BYTES])
            .unwrap();
        assert!(
            source
                .iter()
                .cycle()
                .skip(first * voice_input::FRAME_BYTES)
                .take(raw.len())
                .eq(raw.iter()),
            "raw stream discontinuity"
        );
        if wake {
            assert_eq!(voice.status().run, 1);
            assert!(
                first >= word_end && first < word_end + ul9::FRAMES,
                "first={first} word_end={word_end}"
            );
            assert!(first + raw.len() / voice_input::FRAME_BYTES <= 5 * ul9::FRAMES);
        }
        let reference = ul9::decimated(&raw, 0);
        let offset =
            reference.len() - received * FRAME_SAMPLES - dropped - capture.input.reference_offset();
        if wake {
            let from = first + offset * ul9::FACTOR;
            let through = from + received * FRAME_SAMPLES * ul9::FACTOR;
            assert!(from >= word_end + micprobe::decimate::VOICE_TAPS);
            assert!(from <= ul9::COMMAND_START);
            assert!(through >= command_end + micprobe::decimate::VOICE_TAPS);
            let audio: Vec<_> = frames.iter().flat_map(|frame| decoded(frame)).collect();
            let command =
                (ul9::COMMAND_START - from) / ul9::FACTOR..(command_end - from) / ul9::FACTOR;
            assert!(peak(&audio[command]) > 1000);
            println!(
                "UL9 wake word_end={word_end} transmitted={from}..{through} command={}..{command_end}",
                ul9::COMMAND_START
            );
        }
        let reachable = restart_offsets(
            &ends,
            0,
            (before, after),
            PERIOD / ul9::FACTOR,
            capture.input.reference_offset(),
            |since| capture.tap.skipped_samples_since(since),
        );
        assert!(
            reachable.iter().any(|range| range.contains(&offset)),
            "offset={offset}, reachable={reachable:?}"
        );
        let safe = if press.is_some() {
            let safe = ul9::decimated(&raw[..safe_periods * BYTES], 0);
            let queued_end = offset + received * FRAME_SAMPLES + dropped;
            assert!(
                queued_end <= safe.len(),
                "queue ends at {queued_end}, safe through {} samples",
                safe.len()
            );
            assert!(ends.len() > PRESS);
            println!(
                "UL9 mute safe_periods={safe_periods} open_periods={} queued_end={queued_end} safe_samples={}",
                ends.len(),
                safe.len()
            );
            safe
        } else {
            reference
        };
        let expected = ul9::frames(&safe[offset..]);
        assert!(
            expected.starts_with(&frames),
            "wrong audio at offset {offset}"
        );
        expect_silence(&mut client);
        end_run(&mut client);
        wait_phase(&voice, "idle");
        assert_eq!(voice.start(1), Err(refusal));
        assert!(capture.tap.start(1).is_none());
        println!(
            "UL9 timed Noise verified stop={stop:?} received={received} offset={offset} dropped={dropped}"
        );
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    #[test]
    #[ignore = "only in an isolated ARM64 snd-aloop guest"]
    fn encrypted_ul9_delayed_mute() {
        const PERIOD: usize = 1920;
        let Built {
            voice, mut capture, ..
        } = build(stepped(), &options(None)).unwrap();
        let mut config = noise_config();
        config.voice = Some(Arc::clone(&voice));
        let mut client = connect(start(config));
        subscribe_client(&mut client, 4);
        ul9::open_aligned(&mut capture);
        let source = ul9::source();
        let start = capture.microphones.frame();
        let skipped = ul9::skipped(&capture, PERIOD);
        let offset = skipped - capture.input.reference_offset();
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        let peer = aborted_client(client);
        let mut press = None;
        let mut opened = 0;
        let mut periods = 0;
        crate::encrypted_loop::ul9_stream(&source, None, |period| {
            let bytes = period.unwrap();
            assert_eq!(bytes.len(), PERIOD * voice_input::FRAME_BYTES);
            periods += 1;
            let end = start + periods * PERIOD as u64;
            let muted = press.is_some_and(|(_, report)| end >= report);
            if muted && opened == periods - 1 {
                assert_eq!(voice.status().phase, "streaming");
                assert_eq!(voice.status().mute, Mute::Off);
            }
            let state = ul9::deliver(&mut capture, bytes);
            if muted {
                assert_eq!(state, State::Closed(Reason::Gate(Closed::Muted)));
                assert_eq!(voice.status().mute, Mute::On);
            } else {
                assert_eq!(state, State::Open);
                opened += 1;
            }
            if periods == 30 {
                press = Some(capture.microphones.press(250 * FRAMES_PER_MS));
            }
        })
        .unwrap();
        let (at, reported) = press.unwrap();
        assert_eq!(reported - at, 250 * FRAMES_PER_MS);
        assert_eq!(periods, 50);
        let before = (at - start) as usize;
        let safe = ul9::decimated(&source[..before * voice_input::FRAME_BYTES], 0);
        let queued = opened as usize * PERIOD / ul9::FACTOR - skipped;
        assert!(offset + queued <= safe.len());
        let allowed = ul9::frames(&safe[offset..offset + queued]);
        assert_eq!(allowed.len(), 15);
        let (mut client, received) = peer.join().unwrap();
        assert!(received.len() >= 10);
        assert!(allowed.starts_with(&received));
        assert_eq!(voice.status().sent as usize, received.len());
        let discarded = queued - received.len() * FRAME_SAMPLES;
        assert!(discarded > 0);
        assert_eq!(capture.tap.dropped(), discarded as u64);
        end_run(&mut client);
        wait_phase(&voice, "idle");
        expect_silence(&mut client);
        assert_eq!(voice.start(1), Err(Refused::Muted));
        assert!(capture.tap.start(1).is_none());
        let released = capture.microphones.release(0).unwrap();
        ul9::open_aligned(&mut capture);
        let hold = capture.microphones.frame() - released;
        assert!(hold >= HOLD);
        expect_silence(&mut client);
        let mut next = source;
        for frame in next.as_chunks_mut::<{ voice_input::FRAME_BYTES }>().0 {
            frame.rotate_left(4);
        }
        let expected = ul9::frames(&ul9::decimated(&next, 0)[offset..]);
        assert_ne!(expected[0], received[0]);
        voice.start(3).unwrap();
        for part in next
            .as_chunks::<{ PERIOD * voice_input::FRAME_BYTES }>()
            .0
            .iter()
            .take(25)
        {
            assert_eq!(ul9::deliver(&mut capture, part), State::Open);
        }
        accept(&mut client);
        for wanted in &expected[..3] {
            assert!(audio(&client.expect(AUDIO)).unwrap() == *wanted);
        }
        assert_eq!(client.expect(AUDIO), [0x10, 1]);
        end_run(&mut client);
        wait_phase(&voice, "idle");
        expect_silence(&mut client);
        println!(
            "UL9 mute press={before} report={} opened={opened} sent={} discarded={discarded} hold={hold} fresh=3",
            reported - start,
            received.len()
        );
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    #[test]
    #[ignore = "only in an isolated ARM64 snd-aloop guest"]
    fn encrypted_ul9_overrun() {
        interrupted_ul9(crate::encrypted_loop::Interruption::Overrun);
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    #[test]
    #[ignore = "only in an isolated ARM64 snd-aloop guest"]
    fn encrypted_ul9_missed_period() {
        interrupted_ul9(crate::encrypted_loop::Interruption::Missed);
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    fn interrupted_ul9(action: crate::encrypted_loop::Interruption) {
        use crate::encrypted_loop::Interruption;
        let reason = match action {
            Interruption::Overrun => Closed::Xrun,
            Interruption::Missed => Closed::Fault,
        };
        let Built {
            voice, mut capture, ..
        } = build(stepped(), &options(None)).unwrap();
        let mut config = noise_config();
        config.voice = Some(Arc::clone(&voice));
        let mut client = connect(start(config));
        subscribe_client(&mut client, 4);
        ul9::open_aligned(&mut capture);
        let source = ul9::source();
        let offset = ul9::skipped(&capture, 1920) - capture.input.reference_offset();
        let expected = ul9::frames(&ul9::decimated(&source, 0)[offset..]);
        voice.start(MAX_FRAMES).unwrap();
        accept(&mut client);
        let peer = aborted_client(client);
        let mut live = 0;
        let result =
            crate::encrypted_loop::ul9_stream(&source, Some(action), |period| match period {
                Ok(part) => {
                    assert_eq!(ul9::deliver(&mut capture, part), State::Open);
                    live = voice.status().sent;
                }
                Err(error) => {
                    let before = voice.status();
                    capture.capture_fault(error);
                    assert_eq!(before.phase, "streaming");
                    assert_eq!(before.mute, Mute::Off);
                }
            });
        assert!(
            matches!(
                (action, result),
                (Interruption::Overrun, Err(CaptureFault::Xrun))
                    | (Interruption::Missed, Err(CaptureFault::Clock(_)))
            ),
            "{action:?}: {result:?}"
        );
        assert!(live >= 10, "only {live} frames sent during capture");
        assert_eq!(capture.input.state(), State::Closed(Reason::Gate(reason)));
        assert_eq!(voice.status().mute, Mute::Unknown);
        let (mut client, frames) = peer.join().unwrap();
        let received = frames.len();
        assert!(
            expected.starts_with(&frames),
            "wrong audio in {received} frames"
        );
        assert_eq!(received, voice.status().sent as usize);
        expect_silence(&mut client);
        end_run(&mut client);
        wait_phase(&voice, "idle");
        assert_eq!(voice.start(1), Err(Refused::MuteUnknown));
        assert!(capture.tap.start(1).is_none());
        println!("UL9 {action:?} closed input live={live} received={received}");
    }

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
                age50: false,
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
            "simulated-ul9:age51",
            "simulated-ul9150",
        ] {
            assert_eq!(profile(name), None);
        }
    }

    #[test]
    fn a_malformed_period_ends_the_run_it_interrupts() {
        for how in KINDS {
            let Built {
                voice, mut capture, ..
            } = build(stepped(), &options(None)).unwrap();
            let _link = subscribe(&voice);
            open(&mut capture);
            assert_eq!(voice.status().mute, Mute::Off, "{how}");
            voice.start(94).unwrap();
            let run = voice.status().run;
            assert_eq!(voice.status().phase, "starting", "{how}");
            steps(&mut capture, 5 * FRAMES_PER_MS);
            assert_eq!(voice.status().phase, "starting", "{how}");
            assert_eq!(
                malformed(&mut capture, how),
                State::Closed(Reason::Malformed),
                "{how}"
            );
            let status = voice.status();
            assert_eq!((status.run, status.phase), (run, "idle"), "{how}");
            assert_eq!(status.mute, Mute::Unknown, "{how}");
            assert_eq!(voice.start(94), Err(Refused::MuteUnknown), "{how}");
            assert!(capture.tap.start(1).is_none(), "{how}");
            let reopened = open(&mut capture);
            assert!(reopened >= HOLD, "{how}: {reopened}");
            voice.start(94).unwrap();
            assert_eq!(voice.status().run, run.wrapping_add(1), "{how}");
        }
    }

    #[test]
    fn a_malformed_period_leaves_no_audio_for_the_next_run() {
        for how in KINDS {
            let speech: Arc<[i16]> = (0..4000)
                .map(|i| if i / 20 % 2 == 0 { LOUD } else { -LOUD })
                .collect();
            let Built { mut capture, .. } = build(stepped(), &options(None)).unwrap();
            open(&mut capture);
            let mut session = capture.tap.start(usize::MAX).unwrap();
            let mut heard = Vec::new();
            steps(&mut capture, 600 * FRAMES_PER_MS);
            drain(&mut session, &mut heard);
            assert!(heard.len() > 1000, "{how}: {}", heard.len());
            let quiet = peak(&heard);
            heard.clear();
            capture.microphones.say(speech);
            steps(&mut capture, 600 * FRAMES_PER_MS);
            assert_eq!(drain(&mut session, &mut heard), Pulled::Pending, "{how}");
            let loud = peak(&heard);
            assert!(loud > 3 * quiet, "{how}: {loud} {quiet}");
            steps(&mut capture, 100 * FRAMES_PER_MS);
            assert_eq!(capture.tap.dropped(), 0, "{how}");
            assert_eq!(
                malformed(&mut capture, how),
                State::Closed(Reason::Malformed),
                "{how}"
            );
            assert!(capture.tap.dropped() > 0, "{how}");
            let mut stale = Vec::new();
            assert_eq!(drain(&mut session, &mut stale), Pulled::Lost, "{how}");
            assert!(stale.is_empty(), "{how}");
            drop(session);
            open(&mut capture);
            let mut session = capture.tap.start(usize::MAX).unwrap();
            let mut next = Vec::new();
            for _ in 0..40 {
                steps(&mut capture, 20 * FRAMES_PER_MS);
                drain(&mut session, &mut next);
            }
            assert!(next.len() > 8000, "{how}: {}", next.len());
            assert!(peak(&next) < loud / 2, "{how}: {} {loud}", peak(&next));
        }
    }

    fn decoded(frame: &[u8]) -> Vec<i16> {
        frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    }

    fn interruptions() -> impl Iterator<Item = (String, Option<CaptureFault>)> {
        let faults = [
            CaptureFault::Geometry,
            CaptureFault::Buffer,
            CaptureFault::Timeout,
            CaptureFault::Xrun,
            CaptureFault::State,
            CaptureFault::Short(1),
            CaptureFault::Clock(voice_input::pointer::Error::Step),
            CaptureFault::Errno(-5),
        ];
        KINDS
            .into_iter()
            .map(|name| (name.to_owned(), None))
            .chain(faults.into_iter().map(|f| (format!("{f:?}"), Some(f))))
    }

    fn interrupt(capture: &mut Capture, how: &str, fault: Option<CaptureFault>) {
        if let Some(fault) = fault {
            capture.capture_fault(fault);
            let closed = if fault == CaptureFault::Xrun {
                Closed::Xrun
            } else {
                Closed::Fault
            };
            assert_eq!(
                capture.input.state(),
                State::Closed(Reason::Gate(closed)),
                "{how}"
            );
        } else {
            assert_eq!(
                malformed(capture, how),
                State::Closed(Reason::Malformed),
                "{how}"
            );
        }
    }

    struct DelayedTap {
        source: TapSource,
        clock: Arc<AtomicU64>,
        delay_ns: u64,
        delay_on: Supply,
    }

    impl AudioSource for DelayedTap {
        fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
            let result = self.source.read(frame);
            if result == self.delay_on {
                self.clock.fetch_add(self.delay_ns, Ordering::SeqCst);
            }
            result
        }

        fn capture(&self) -> Captures {
            self.source.capture()
        }

        #[cfg(feature = "simulated-peripherals")]
        fn discard(&mut self) {
            self.source.discard();
        }
    }

    #[test]
    fn encrypted_audio_stops_during_switch_poll() {
        for cause in ["unplug", "lost", "press", "pulse", "clear"] {
            let time = Arc::new(AtomicU64::new(START_NS));
            let (paused, waiting) = channel();
            let (resume, permit) = channel();
            let polling = Arc::new(std::sync::OnceLock::new());
            let clock: Clock = {
                let time = Arc::clone(&time);
                let polling = Arc::clone(&polling);
                let calls = AtomicU64::new(0);
                let permit = std::sync::Mutex::new(permit);
                Arc::new(move || {
                    if polling.get() == Some(&thread::current().id())
                        && calls.fetch_add(1, Ordering::SeqCst) == 2
                    {
                        paused.send(()).unwrap();
                        permit
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(5))
                            .unwrap();
                    }
                    time.load(Ordering::SeqCst)
                })
            };
            let mut mics = Microphones::new(
                {
                    let time = Arc::clone(&time);
                    Arc::new(move || time.load(Ordering::SeqCst))
                },
                SEED,
            );
            let (mut input, tap) = Input::ul9(
                mics.switch(),
                POLARITY,
                0,
                policy(SYNTHETIC_LATENCY_MS),
                clock,
            )
            .unwrap();
            let voice = Arc::new(voice(tap.clone()));
            let mut config = noise_config();
            config.voice = Some(Arc::clone(&voice));
            let mut client = connect(start(config));
            subscribe_client(&mut client, 4);
            let mut feed = |mics: &mut Microphones| {
                let (block, end) = mics.block_of(1920);
                time.store(end.mono_ns, Ordering::SeqCst);
                input.block(&block, end)
            };
            for _ in 0..100 {
                if feed(&mut mics) == State::Open {
                    break;
                }
            }
            voice.set_mute(Mute::Off);
            voice.start(1).unwrap();
            for _ in 0..35 {
                assert_eq!(feed(&mut mics), State::Open);
            }
            let now = time.load(Ordering::SeqCst);
            match cause {
                "unplug" => mics.switch().unplug(UNPLUGGED_NS),
                "lost" => mics.switch().lose_events(),
                "press" | "pulse" => {
                    mics.switch().schedule_edge(now + 1_000_000, true);
                    if cause == "pulse" {
                        mics.switch().schedule_edge(now + 2_000_000, false);
                    }
                }
                _ => {}
            }
            assert!(!client.expect(RUN_REQUEST).is_empty());
            thread::scope(|scope| {
                let poll = scope.spawn(|| {
                    polling.set(thread::current().id()).unwrap();
                    feed(&mut mics)
                });
                waiting.recv_timeout(Duration::from_secs(5)).unwrap();
                if cause != "clear" {
                    assert!(client.expect(RUN_REQUEST).is_empty(), "{cause}");
                    assert_eq!(voice.status().sent, 0, "{cause}");
                }
                client.send(crate::voice::RUN_RESPONSE as u16, &[]);
                if cause == "clear" {
                    assert_eq!(audio(&client.expect(AUDIO)).unwrap().len(), FRAME_BYTES);
                } else {
                    assert!(client.expect(RUN_REQUEST).is_empty(), "{cause}");
                    assert_eq!(voice.status().sent, 0, "{cause}");
                    assert!(tap.dropped() >= FRAME_SAMPLES as u64, "{cause}");
                    assert!(tap.start(1).is_none());
                }
                resume.send(()).unwrap();
                let state = poll.join().unwrap();
                if cause != "clear" {
                    assert!(matches!(state, State::Closed(_)), "{cause}");
                }
            });
            if cause == "clear" {
                assert_eq!(client.expect(AUDIO), [0x10, 1]);
            }
            end_run(&mut client);
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
        }
    }

    #[test]
    fn encrypted_audio_rechecks_switch_age_after_dequeue() {
        for age50 in [false, true] {
            let limit = if age50 { 50_000_000 } else { 100_000_000 };
            for delay_on in [Supply::Frame, Supply::End] {
                for delay_ns in [limit - 1, limit] {
                    let profile = Profile { age50, ..stepped() };
                    let Built { mut capture, .. } = build(profile, &options(None)).unwrap();
                    let tap = capture.tap.clone();
                    let clock = Arc::clone(capture.stepped.as_ref().unwrap());
                    let voice = Arc::new(Voice::with_source(
                        Timing::default(),
                        Box::new(move |frames| {
                            Some(Box::new(DelayedTap {
                                source: TapSource(tap.start(frames as usize * FRAME_SAMPLES)?),
                                clock: Arc::clone(&clock),
                                delay_ns,
                                delay_on,
                            }))
                        }),
                    ));
                    capture.voice = Arc::clone(&voice);
                    let mut config = noise_config();
                    config.voice = Some(Arc::clone(&voice));
                    let mut client = connect(start(config));
                    subscribe_client(&mut client, 4);
                    open(&mut capture);
                    voice.start(1).unwrap();
                    steps(&mut capture, 700 * FRAMES_PER_MS);
                    accept(&mut client);
                    let expired = delay_ns == limit;
                    let sent = u32::from(!expired || delay_on == Supply::End);
                    if sent == 1 {
                        assert_eq!(audio(&client.expect(AUDIO)).unwrap().len(), FRAME_BYTES);
                    }
                    if expired {
                        assert!(client.expect(RUN_REQUEST).is_empty());
                        assert!(capture.tap.start(1).is_none());
                        assert!(capture.tap.dropped() > 0);
                    } else {
                        assert_eq!(client.expect(AUDIO), [0x10, 1]);
                    }
                    assert_eq!(voice.status().sent, sent);
                    end_run(&mut client);
                    wait_phase(&voice, "idle");
                    expect_silence(&mut client);
                }
            }
        }
    }

    #[test]
    fn a_malformed_period_aborts_a_streaming_run_and_leaves_nothing_for_the_next() {
        let speech: Arc<[i16]> = (0..4000)
            .map(|i| if i / 20 % 2 == 0 { LOUD } else { -LOUD })
            .collect();
        let mut synthetic = Synthetic::new(8);
        let mut synthetic_frame = [0u8; FRAME_BYTES];
        let mut synthetic_frames = Vec::new();
        while synthetic.read(&mut synthetic_frame) == Supply::Frame {
            synthetic_frames.push(synthetic_frame.to_vec());
        }
        for (how, fault) in interruptions() {
            let Built {
                voice, mut capture, ..
            } = build(stepped(), &options(None)).unwrap();
            let mut config = noise_config();
            config.voice = Some(Arc::clone(&voice));
            let mut client = connect(start(config));
            subscribe_client(&mut client, 4);
            open(&mut capture);
            assert_eq!(voice.status().mute, Mute::Off, "{how}");
            voice.start(MAX_FRAMES).unwrap();
            let run = voice.status().run;
            accept(&mut client);
            steps(&mut capture, 600 * FRAMES_PER_MS);
            let mut received = Vec::new();
            for _ in 0..3 {
                let frame = audio(&client.expect(AUDIO)).unwrap();
                assert_eq!(frame.len(), FRAME_BYTES, "{how}");
                assert!(!synthetic_frames.contains(&frame), "{how}");
                received.push(frame);
            }
            let quiet = received.iter().map(|f| peak(&decoded(f))).max().unwrap();
            assert!(quiet > 0 && quiet < LOUD / 4, "{how}: {quiet}");
            assert_eq!(voice.status().phase, "streaming", "{how}");
            assert_eq!(capture.tap.dropped(), 0, "{how}");

            capture.microphones.say(Arc::clone(&speech));
            steps(&mut capture, 500 * FRAMES_PER_MS);
            assert_eq!(voice.status().phase, "streaming", "{how}");
            interrupt(&mut capture, &how, fault);
            let status = voice.status();
            assert!(matches!(status.phase, "aborting" | "draining"), "{how}");
            assert_eq!(status.run, run, "{how}");
            assert_eq!(status.mute, Mute::Unknown, "{how}");
            let sent = status.sent as usize;
            assert!(sent >= received.len(), "{how}: {sent}");
            let stale = capture.tap.dropped();
            assert!(stale >= 10 * FRAME_SAMPLES as u64, "{how}: {stale}");

            loop {
                let (kind, payload) = client.receive().unwrap();
                match kind {
                    AUDIO => received.push(audio(&payload).unwrap()),
                    RUN_REQUEST => {
                        assert!(payload.is_empty(), "{how}");
                        break;
                    }
                    other => panic!("{how}: {other}"),
                }
            }
            assert_eq!(received.len(), sent, "{how}");
            assert_eq!(voice.status().sent as usize, sent, "{how}");
            for frame in &received {
                let heard = peak(&decoded(frame));
                assert!(heard > 0 && heard < LOUD / 4, "{how}: {heard}");
            }
            expect_silence(&mut client);
            assert_eq!(voice.status().mute, Mute::Unknown, "{how}");
            end_run(&mut client);
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
            assert_eq!(voice.status().mute, Mute::Unknown, "{how}");
            assert_eq!(voice.start(MAX_FRAMES), Err(Refused::MuteUnknown), "{how}");
            assert!(capture.tap.start(1).is_none(), "{how}");

            let from = capture.microphones.frame();
            loop {
                let state = step(&mut capture);
                if state == State::Open {
                    break;
                }
                assert_eq!(voice.status().mute, Mute::Unknown, "{how}: {state:?}");
                assert_eq!(voice.start(1), Err(Refused::MuteUnknown), "{how}");
                assert!(capture.microphones.frame() < from + 20 * HOLD, "{how}");
            }
            assert!(capture.microphones.frame() - from >= HOLD, "{how}");
            assert_eq!(voice.status().mute, Mute::Off, "{how}");

            voice.start(12).unwrap();
            assert_eq!(voice.status().run, run.wrapping_add(1), "{how}");
            accept(&mut client);
            steps(&mut capture, 800 * FRAMES_PER_MS);
            let mut next = Vec::new();
            for _ in 0..12 {
                next.push(audio(&client.expect(AUDIO)).unwrap());
            }
            assert_eq!(client.expect(AUDIO), [0x10, 1], "{how}");
            end_run(&mut client);
            wait_phase(&voice, "idle");
            for frame in &next {
                let heard = peak(&decoded(frame));
                assert!(heard > 0 && heard < LOUD / 4, "{how}: {heard}");
                assert!(!synthetic_frames.contains(frame), "{how}");
            }
            expect_silence(&mut client);
            assert_eq!(voice.status().mute, Mute::Off, "{how}");
        }
    }

    #[cfg(feature = "announce")]
    mod release {
        use super::*;
        use crate::{
            output::Order,
            speech::{Completion, Speaker},
        };
        use micprobe::decimate::{Decimator, VOICE_TAPS};
        use std::sync::atomic::AtomicBool;

        const PERIOD: usize = 1920;
        const FACTOR: usize = UL9_RATE as usize / SAMPLE_RATE;

        #[derive(Default)]
        struct Playback {
            generation: AtomicU64,
            busy: AtomicBool,
        }

        impl Speaker for Playback {
            fn speak(&self, _: &[&str], _: Order, _: Completion) -> Result<u64, String> {
                unreachable!()
            }

            fn hush(&self, _: u64) {
                unreachable!()
            }

            fn interrupt(&self) {}

            fn generation(&self) -> u64 {
                self.generation.load(Ordering::SeqCst)
            }

            fn playing(&self) -> bool {
                false
            }

            fn quiet(&self) -> bool {
                !self.busy.load(Ordering::SeqCst)
            }
        }

        fn period(capture: &mut Capture, release: Option<&Playback>, raw: &mut Vec<f64>) -> State {
            let (mut block, stamp) = capture.microphones.block_of(PERIOD as u64);
            let now = capture.stepped.as_ref().unwrap();
            if let Some(output) = release {
                let release_frame = capture.microphones.frame() - PERIOD as u64 / 2;
                now.store(
                    capture.microphones.timebase().ns(release_frame),
                    Ordering::SeqCst,
                );
                block[0][..PERIOD / 2].fill(i32::MAX / 2);
                output.busy.store(false, Ordering::SeqCst);
            }
            raw.extend(block[0].iter().map(|&v| f64::from(v) / 2_147_483_648.0));
            now.store(stamp.mono_ns, Ordering::SeqCst);
            capture.deliver(&Period::new(block).0, stamp)
        }

        fn boundary(draining: bool) {
            let model = PathBuf::from(env::var_os("OPENDOT_WAKE_WORD_MODEL").unwrap());
            let word =
                recording(Path::new(&env::var_os("OPENDOT_WAKE_WORD_SPEECH").unwrap())).unwrap();
            let Built {
                voice, mut capture, ..
            } = build(stepped(), &options(Some(model))).unwrap();
            let output = Arc::new(Playback::default());
            assert!(voice.set_speaker(output.clone()));
            let _link = subscribe(&voice);
            let mut raw = Vec::new();
            while period(&mut capture, None, &mut raw) != State::Open {
                assert!(raw.len() < UL9_RATE as usize);
            }
            capture.listener.as_mut().unwrap().trace = Some(Vec::new());
            for _ in 0..100 {
                assert_eq!(period(&mut capture, None, &mut raw), State::Open);
            }
            capture.microphones.say(Arc::clone(&word));
            for _ in 0..(word.len() / 2 + capture.input.reference_offset()) / (PERIOD / FACTOR) {
                assert_eq!(period(&mut capture, None, &mut raw), State::Open);
            }
            let trace = capture.listener.as_mut().unwrap().trace.as_mut().unwrap();
            assert!(trace.len() > SAMPLE_RATE);
            trace.clear();
            output.generation.fetch_add(1, Ordering::SeqCst);
            output.busy.store(true, Ordering::SeqCst);
            if draining {
                for _ in 0..20 {
                    assert_eq!(period(&mut capture, None, &mut raw), State::Open);
                    assert!(!capture.listener.as_ref().unwrap().is_listening());
                }
            }
            raw.clear();
            capture.microphones.say(vec![-LOUD; SAMPLE_RATE / 5].into());
            assert_eq!(period(&mut capture, Some(&output), &mut raw), State::Open);
            for _ in 1..30 {
                assert_eq!(period(&mut capture, None, &mut raw), State::Open);
            }
            let trace = capture.listener.as_mut().unwrap().trace.take().unwrap();
            let mut reference = Vec::new();
            Decimator::to_voice(UL9_RATE)
                .unwrap()
                .process(&raw, &mut reference);
            let first = (2 * PERIOD + VOICE_TAPS - 1).div_ceil(FACTOR);
            let oldest = (first + 1) * FACTOR - VOICE_TAPS;
            assert!(oldest >= PERIOD / 2);
            let end = reference.len() - capture.input.reference_offset();
            let expected: Vec<_> = reference[first..end]
                .iter()
                .map(|&v| voice_input::pcm(v as f32))
                .collect();
            assert!(expected.iter().any(|&v| v < -LOUD / 2));
            assert_eq!(trace.len(), expected.len());
            assert_eq!(trace.iter().zip(&expected).position(|(a, b)| a != b), None);
            assert_eq!(voice.status().run, 0);
            eprintln!(
                "release draining={draining} first_source={oldest} release={} matched={}",
                PERIOD / 2,
                trace.len()
            );
            steps(&mut capture, 2 * u64::from(UL9_RATE));
            assert_eq!(voice.status().run, 0);
            capture.microphones.say(word);
            steps(&mut capture, 2 * u64::from(UL9_RATE));
            assert_eq!(voice.status().run, 1);
        }

        #[test]
        #[ignore = "needs OPENDOT_WAKE_WORD_MODEL and OPENDOT_WAKE_WORD_SPEECH"]
        fn draining_discards_retained_audio() {
            boundary(true);
        }

        #[test]
        #[ignore = "needs OPENDOT_WAKE_WORD_MODEL and OPENDOT_WAKE_WORD_SPEECH"]
        fn playback_between_periods_discards_retained_audio() {
            boundary(false);
        }
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL"]
    fn a_stalled_wake_listener_closes_the_input_before_delivery_returns() {
        let model = env::var_os("OPENDOT_WAKE_WORD_MODEL").expect("OPENDOT_WAKE_WORD_MODEL");
        let Built {
            voice, mut capture, ..
        } = build(stepped(), &options(Some(PathBuf::from(model)))).unwrap();
        open(&mut capture);
        let _link = subscribe(&voice);
        let time = capture.stepped.clone().unwrap();
        let original = capture.clock.clone();
        capture.clock = Arc::new(move || time.fetch_add(100_000_000, Ordering::SeqCst));
        assert_eq!(step(&mut capture), State::Closed(Reason::Clock));
        assert!(!capture.listener.as_ref().unwrap().is_listening());
        assert_eq!(voice.status().mute, Mute::Unknown);
        assert_eq!(voice.start(1), Err(Refused::MuteUnknown));
        assert!(capture.tap.start(1).is_none());
        capture.clock = original;
        capture.microphones.lose_frames(100 * FRAMES_PER_MS);
        assert!(open(&mut capture) >= HOLD);
        assert_eq!(step(&mut capture), State::Open);
        assert!(capture.listener.as_ref().unwrap().is_listening());
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL"]
    fn a_malformed_period_clears_the_wake_listener() {
        let model = env::var_os("OPENDOT_WAKE_WORD_MODEL").expect("OPENDOT_WAKE_WORD_MODEL");
        for (how, fault) in interruptions() {
            let Built {
                voice, mut capture, ..
            } = build(stepped(), &options(Some(PathBuf::from(&model)))).unwrap();
            let _link = subscribe(&voice);
            assert!(!capture.listener.as_ref().unwrap().is_listening());
            open(&mut capture);
            steps(&mut capture, 200 * FRAMES_PER_MS);
            assert!(capture.listener.as_ref().unwrap().is_listening(), "{how}");
            interrupt(&mut capture, &how, fault);
            assert!(!capture.listener.as_ref().unwrap().is_listening(), "{how}");
            assert_eq!(voice.status().mute, Mute::Unknown, "{how}");
            assert_eq!(voice.status().phase, "idle", "{how}");
            open(&mut capture);
            steps(&mut capture, 200 * FRAMES_PER_MS);
            assert!(capture.listener.as_ref().unwrap().is_listening(), "{how}");
        }
    }

    #[test]
    #[ignore = "needs OPENDOT_WAKE_WORD_MODEL"]
    fn the_clock_is_read_only_after_the_listening_succeeds() {
        let model = env::var_os("OPENDOT_WAKE_WORD_MODEL").expect("OPENDOT_WAKE_WORD_MODEL");
        let Built {
            voice, mut capture, ..
        } = build(stepped(), &options(Some(PathBuf::from(model)))).unwrap();
        let reads = Arc::new(std::sync::Mutex::new(Vec::new()));
        let inner = Arc::clone(&capture.clock);
        let probe = Arc::clone(&voice);
        let log = Arc::clone(&reads);
        capture.clock = Arc::new(move || {
            let now = inner();
            log.lock().unwrap().push((now, probe.listening().is_some()));
            now
        });
        open(&mut capture);
        steps(&mut capture, 200 * FRAMES_PER_MS);
        assert!(voice.listening().is_none());
        assert!(reads.lock().unwrap().is_empty());
        let _link = subscribe(&voice);
        assert!(voice.listening().is_some());
        reads.lock().unwrap().clear();
        steps(&mut capture, 200 * FRAMES_PER_MS);
        assert_eq!(reads.lock().unwrap().len(), 1);
        capture.listener.as_mut().unwrap().clear();
        steps(&mut capture, 200 * FRAMES_PER_MS);
        let reads = reads.lock().unwrap();
        assert_eq!(reads.len(), 2);
        assert!(reads.iter().all(|(_, listening)| *listening));
        assert!(reads.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    }

    #[test]
    fn the_console_has_no_way_to_send_a_bad_period() {
        for line in [
            "malformed",
            "period",
            "corrupt",
            "bytes",
            "truncate",
            "fault",
            "oversized",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
    }

    #[test]
    fn shorter_retention_requires_a_fresher_switch_reading() {
        for (source, age_ms, delay) in [
            ("simulated-ul9:stepped", 100_u64, 33_612),
            ("simulated-ul9:age50:stepped", 50, 28_812),
        ] {
            for before in [true, false] {
                let profile = profile(source).unwrap();
                let mut capture = build(profile, &options(None)).unwrap().capture;
                assert_eq!(capture.input.retention_frames(), delay);
                assert_eq!(capture.input.reference_offset(), delay / 6);
                assert_eq!(capture.input.policy().switch_latency(), Some(24_012));
                open(&mut capture);
                let elapsed = age_ms * 1_000_000 - u64::from(before);
                capture
                    .stepped
                    .as_ref()
                    .unwrap()
                    .fetch_add(elapsed, Ordering::SeqCst);
                assert_eq!(capture.tap.start(1).is_some(), before, "{source}");
            }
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

    #[cfg(all(opendot_aloop, feature = "announce"))]
    mod ul9 {
        use super::*;
        use micprobe::{decimate::Decimator, frame::UL9_CHANNELS};
        use voice_input::{FRAME_BYTES as SLOT_BYTES, pcm, simulation::sample};

        pub const FRAMES: usize = 96_000;
        pub const BYTES: usize = FRAMES * SLOT_BYTES;
        pub const FACTOR: usize = UL9_RATE as usize / SAMPLE_RATE;
        pub const SENT: usize = 31;
        pub const STEP: u64 = 480;
        pub const PERIODS: [usize; 8] = [1024, 1, 1500, 37, 960, 4800, 7, 480];
        const TONES: [u32; UL9_CHANNELS] = [440, 610, 870, 1130, 1490, 1970];

        pub const COMMAND_START: usize = 5 * FRAMES / 2;

        pub fn wake_source(speech: &[i16], command: &[i16]) -> (Vec<u8>, usize, usize) {
            assert!(command.len() <= SAMPLE_RATE);
            assert!(speech.len() <= SAMPLE_RATE);
            let mut source = Vec::with_capacity(4 * BYTES);
            for frame in 0..4 * FRAMES {
                let (start, clip) = if frame < COMMAND_START {
                    (FRAMES, speech)
                } else {
                    (COMMAND_START, command)
                };
                let spoken = frame.checked_sub(start).map_or(0, |at| {
                    let (i, phase) = (at / FACTOR, at % FACTOR);
                    let value = |n| i64::from(clip.get(n).copied().unwrap_or(0));
                    (((FACTOR - phase) as i64 * value(i) + phase as i64 * value(i + 1)) * 65536
                        / FACTOR as i64) as i32
                });
                for channel in 0..UL9_CHANNELS {
                    let noise = sample(frame as u64, channel, false) / 128;
                    let level = if channel == 0 {
                        spoken.saturating_add(noise)
                    } else {
                        noise
                    };
                    source.extend_from_slice(&level.to_le_bytes());
                }
            }
            (
                source,
                FRAMES + speech.len() * FACTOR,
                COMMAND_START + command.len() * FACTOR,
            )
        }

        pub fn source() -> Vec<u8> {
            (0..FRAMES)
                .flat_map(|frame| {
                    (0..UL9_CHANNELS).map(move |channel| {
                        let time = frame as f64 / f64::from(UL9_RATE);
                        let turn = std::f64::consts::TAU * time;
                        let tone = (turn * f64::from(TONES[channel])).sin();
                        let swell = 0.6 + 0.4 * (turn * 3.0).sin();
                        let noise = sample(frame as u64, channel, false) / 16;
                        (tone * swell * f64::from(1 << 29)) as i32 + noise
                    })
                })
                .flat_map(i32::to_le_bytes)
                .collect()
        }

        pub fn decimated(bytes: &[u8], channel: usize) -> Vec<i16> {
            let input: Vec<f64> = bytes
                .as_chunks::<SLOT_BYTES>()
                .0
                .iter()
                .map(|frame| {
                    let value = i32::from_le_bytes(frame.as_chunks::<4>().0[channel]);
                    f64::from(value) / 2_147_483_648.0
                })
                .collect();
            let mut output = Vec::new();
            Decimator::to_voice(UL9_RATE)
                .unwrap()
                .process(&input, &mut output);
            output.into_iter().map(|value| pcm(value as f32)).collect()
        }

        pub fn frames(samples: &[i16]) -> Vec<Vec<u8>> {
            samples
                .as_chunks::<FRAME_SAMPLES>()
                .0
                .iter()
                .map(|frame| frame.iter().flat_map(|s| s.to_le_bytes()).collect())
                .collect()
        }

        pub fn step_by(capture: &mut Capture, frames: u64) -> State {
            let (block, captured) = capture.microphones.block_of(frames);
            set(capture, captured.mono_ns);
            capture.deliver(&Period::new(block).0, captured)
        }

        pub fn open_aligned(capture: &mut Capture) {
            let limit = capture.microphones.frame() + 20 * HOLD;
            while step_by(capture, STEP) != State::Open {
                assert!(capture.microphones.frame() < limit);
            }
        }

        fn set(capture: &Capture, now: u64) {
            capture
                .stepped
                .as_ref()
                .unwrap()
                .store(now, Ordering::SeqCst);
        }

        pub fn deliver(capture: &mut Capture, bytes: &[u8]) -> State {
            let frames = bytes.len().div_ceil(SLOT_BYTES) as u64;
            capture.microphones.lose_frames(frames);
            let mono_ns = capture
                .microphones
                .timebase()
                .ns(capture.microphones.frame());
            set(capture, mono_ns);
            let captured = Captured {
                mono_ns,
                uncertainty_ns: 0,
            };
            capture.deliver(bytes, captured)
        }

        pub fn replay(capture: &mut Capture, mut bytes: &[u8]) -> usize {
            let mut periods = 0;
            for size in PERIODS.into_iter().cycle() {
                if bytes.is_empty() {
                    break;
                }
                let (period, rest) = bytes.split_at(bytes.len().min(size * SLOT_BYTES));
                assert_eq!(deliver(capture, period), State::Open, "period {periods}");
                bytes = rest;
                periods += 1;
            }
            periods
        }

        pub fn skipped(capture: &Capture, first: usize) -> usize {
            let timebase = capture.microphones.timebase();
            let now = capture.microphones.frame();
            let since = timebase.ns(now + first as u64) - timebase.ns(now);
            first / FACTOR + capture.tap.skipped_samples_since(since)
        }
    }

    #[cfg(all(opendot_aloop, feature = "announce"))]
    #[test]
    #[ignore = "only in an isolated ARM64 snd-aloop guest"]
    fn encrypted_ul9_periods() {
        let source = ul9::source();
        assert_eq!(source.len(), ul9::BYTES);
        let references: Vec<_> = (0..6).map(|c| ul9::decimated(&source, c)).collect();
        for (channel, reference) in references.iter().enumerate() {
            assert_eq!(reference.len(), ul9::FRAMES / ul9::FACTOR);
            assert!(!references[..channel].contains(reference), "{channel}");
        }
        let reference = &references[0];

        let returned = crate::encrypted_loop::ul9_roundtrip(&source);
        assert_eq!(returned.len(), source.len());
        let differs = source.iter().zip(&returned).position(|(a, b)| a != b);
        assert_eq!(differs, None, "first differing byte");

        let Built {
            voice, mut capture, ..
        } = build(stepped(), &options(None)).unwrap();
        let mut config = noise_config();
        config.voice = Some(Arc::clone(&voice));
        let mut client = connect(start(config));
        subscribe_client(&mut client, 4);

        ul9::open_aligned(&mut capture);
        let skipped = ul9::skipped(&capture, ul9::PERIODS[0]);
        let offset = skipped - capture.input.reference_offset();
        let wanted = ul9::frames(&reference[offset..]);
        assert_eq!(wanted.len(), ul9::SENT);
        let mut synthetic = Synthetic::new(ul9::SENT as u32);
        let mut frame = [0; FRAME_BYTES];
        while synthetic.read(&mut frame) == Supply::Frame {
            assert!(!wanted.iter().any(|wanted| wanted == &frame));
        }
        let quietest = wanted.iter().map(|f| peak(&decoded(f))).min().unwrap();
        assert!(quietest > 1000, "{quietest}");

        let total = ul9::SENT * FRAME_SAMPLES;
        voice.start(ul9::SENT as u32).unwrap();
        let periods = ul9::replay(&mut capture, &returned);
        let mut queued = ul9::FRAMES / ul9::FACTOR - skipped;
        while queued < total {
            assert_eq!(ul9::step_by(&mut capture, ul9::STEP), State::Open);
            queued += ul9::STEP as usize / ul9::FACTOR;
        }
        assert_eq!(capture.tap.dropped(), 0);
        accept(&mut client);
        for (number, wanted) in wanted.iter().enumerate() {
            let received = audio(&client.expect(AUDIO)).unwrap();
            assert!(received == *wanted, "audio frame {number} differs");
        }
        assert_eq!(client.expect(AUDIO), [0x10, 1]);
        end_run(&mut client);
        wait_phase(&voice, "idle");
        assert_eq!(voice.status().sent as usize, ul9::SENT);
        assert_eq!(capture.tap.dropped(), (queued - total) as u64);
        expect_silence(&mut client);

        let mut aborted = Vec::new();
        for fault in ["cut frame", "gap"] {
            ul9::open_aligned(&mut capture);
            assert_eq!(ul9::skipped(&capture, ul9::PERIODS[0]), skipped, "{fault}");
            let dropped = capture.tap.dropped();
            voice.start(MAX_FRAMES).unwrap();
            let run = voice.status().run;
            let (before, after) = returned.split_at(returned.len() / 4 * 3);
            ul9::replay(&mut capture, before);
            let queued = before.len() / voice_input::FRAME_BYTES / ul9::FACTOR - skipped;
            accept(&mut client);
            let mut received = Vec::new();
            for _ in 0..3 {
                received.push(audio(&client.expect(AUDIO)).unwrap());
            }
            let period = &after[..ul9::STEP as usize * voice_input::FRAME_BYTES];
            let state = if fault == "gap" {
                capture.microphones.lose_frames(LOST_FRAMES);
                ul9::deliver(&mut capture, period)
            } else {
                ul9::deliver(&mut capture, &period[..period.len() - 1])
            };
            let reason = if fault == "gap" {
                Reason::Gate(Closed::Unsynced)
            } else {
                Reason::Malformed
            };
            assert_eq!(state, State::Closed(reason), "{fault}");
            assert_eq!(voice.status().mute, Mute::Unknown, "{fault}");
            loop {
                let (kind, payload) = client.receive().unwrap();
                match kind {
                    AUDIO => received.push(audio(&payload).expect("an abort has no end marker")),
                    RUN_REQUEST => {
                        assert!(payload.is_empty(), "{fault}");
                        break;
                    }
                    other => panic!("{fault}: {other}"),
                }
            }
            assert!(wanted.starts_with(&received), "{fault}");
            let status = voice.status();
            assert_eq!(
                (status.run, status.sent as usize),
                (run, received.len()),
                "{fault}"
            );
            let lost = queued - received.len() * FRAME_SAMPLES;
            assert!(lost > 0, "{fault}");
            assert_eq!(capture.tap.dropped() - dropped, lost as u64, "{fault}");
            end_run(&mut client);
            wait_phase(&voice, "idle");
            expect_silence(&mut client);
            assert_eq!(voice.start(1), Err(Refused::MuteUnknown), "{fault}");
            aborted.push(received.len());
        }
        println!(
            "encrypted ul9 verified frames={} periods={periods} sent={} samples={total} offset={offset} quietest_peak={quietest} aborted_after={aborted:?}",
            ul9::FRAMES,
            ul9::SENT,
        );
    }
}
