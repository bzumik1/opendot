use micprobe::{
    decimate::{VOICE_BETA, VOICE_CUTOFF_HZ, VOICE_TAPS, kaiser_lowpass},
    mute::{Closed, Policy},
    mute_sensor::Status,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use voice_input::{
    CAPACITY, Captured, Clock, Input, Polarity, Read, Reason, Session, State, Tap,
    simulation::{
        LONGEST_BLOCK, Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, Switch, frame_at,
        policy, sample,
    },
};

const MS: u64 = 1_000_000;
const FRAMES_PER_MS: u64 = 96;
const HOLD: u64 = 250 * FRAMES_PER_MS;
const LATENCY: u64 = SYNTHETIC_LATENCY_MS as u64 * FRAMES_PER_MS;
const ALL: usize = usize::MAX;

struct Rig {
    now: Arc<AtomicU64>,
    microphones: Microphones,
    input: Input<Switch>,
    tap: Tap,
}

impl Rig {
    fn new(seed: u64, polarity: Polarity, microphone: usize) -> Rig {
        Rig::assuming(SYNTHETIC_LATENCY_MS, seed, polarity, microphone)
    }

    fn assuming(latency_ms: u32, seed: u64, polarity: Polarity, microphone: usize) -> Rig {
        let now = Arc::new(AtomicU64::new(START_NS));
        let read = Arc::clone(&now);
        let clock: Clock = Arc::new(move || read.load(Ordering::SeqCst));
        let microphones = Microphones::new(Arc::clone(&clock), seed);
        let (input, tap) = Input::ul9(
            microphones.switch(),
            polarity,
            microphone,
            policy(latency_ms),
            clock,
        )
        .unwrap();
        Rig {
            now,
            microphones,
            input,
            tap,
        }
    }

    fn open(seed: u64) -> Rig {
        let mut rig = Rig::new(seed, POLARITY, 0);
        rig.until(State::Open);
        rig
    }

    fn step(&mut self) -> State {
        let (block, captured) = self.microphones.block();
        self.now.fetch_max(
            voice_input::simulation::frame_ns(self.microphones.frame()),
            Ordering::SeqCst,
        );
        self.input.block(&block, captured)
    }

    fn until(&mut self, state: State) -> u64 {
        let from = self.microphones.frame();
        while self.step() != state {
            assert!(
                self.microphones.frame() < from + 20 * HOLD,
                "{:?}",
                self.input.state()
            );
        }
        self.microphones.frame()
    }

    fn run(&mut self, frames: u64) {
        let to = self.microphones.frame() + frames;
        while self.microphones.frame() < to {
            self.step();
        }
    }

    fn stream(&mut self, session: &mut Session, frames: u64, out: &mut Vec<i16>) -> Read {
        let to = self.microphones.frame() + frames;
        loop {
            let read = drain(session, out);
            if read != Read::Pending || self.microphones.frame() >= to {
                return read;
            }
            self.step();
        }
    }
}

fn drain(session: &mut Session, out: &mut Vec<i16>) -> Read {
    let mut chunk = [0; 32];
    loop {
        match session.read(&mut chunk) {
            Read::Samples => out.extend(chunk),
            read => return read,
        }
    }
}

struct Reference {
    taps: Vec<f64>,
    channel: usize,
}

impl Reference {
    fn new(channel: usize) -> Reference {
        Reference {
            taps: kaiser_lowpass(VOICE_TAPS, VOICE_CUTOFF_HZ, 96_000.0, VOICE_BETA),
            channel,
        }
    }

    fn value(&self, rig: &Rig, newest: u64) -> i16 {
        let sum: f64 = self
            .taps
            .iter()
            .zip((0..=newest).rev())
            .map(|(tap, frame)| {
                let pressed = rig.microphones.pressed(frame);
                tap * (f64::from(sample(frame, self.channel, pressed)) / 2_147_483_648.0)
            })
            .sum();
        (f64::from(sum as f32) * 32_768.0).round() as i16
    }

    fn locate(&self, rig: &Rig, samples: &[i16], from: u64, to: u64) -> Vec<u64> {
        (from..to)
            .filter(|&first| {
                samples
                    .iter()
                    .zip((first..).step_by(6))
                    .all(|(&sample, newest)| self.value(rig, newest) == sample)
            })
            .collect()
    }
}

fn newest_frames(rig: &Rig, samples: &[i16], from: u64) -> (u64, u64) {
    assert!(!samples.is_empty());
    let found = Reference::new(0).locate(rig, samples, from, from + 4 * LONGEST_BLOCK);
    assert_eq!(found.len(), 1, "{found:?}");
    (found[0], found[0] + 6 * (samples.len() as u64 - 1))
}

#[test]
fn nothing_captured_after_a_press_leaves_at_any_point_of_any_block() {
    let mut random = Microphones::new(Arc::new(|| 0), 99);
    for seed in 1..=60 {
        let mut rig = Rig::open(seed);
        let started = rig.microphones.frame();
        let mut session = rig.tap.start(ALL).unwrap();
        let mut sent = Vec::new();
        let before = 60_000 + random.random(20_000);
        assert_eq!(rig.stream(&mut session, before, &mut sent), Read::Pending);
        let sent_before = sent.len();
        assert!(sent_before > 0);

        let (pressed, edge) = rig.microphones.press(match seed % 4 {
            0 => 100 * FRAMES_PER_MS,
            1 => 105 * FRAMES_PER_MS,
            2 => LATENCY,
            _ => random.random(LATENCY + 1),
        });
        assert_eq!(rig.stream(&mut session, 40_000, &mut sent), Read::Lost);
        assert_eq!(
            rig.input.state(),
            State::Closed(Reason::Gate(Closed::Muted))
        );
        assert!(rig.microphones.frame() - edge <= LONGEST_BLOCK);
        assert!(rig.tap.start(ALL).is_none());
        let (first, last) = newest_frames(&rig, &sent, started);
        assert!(first - 240 >= started);
        assert!(last < pressed, "{last} {pressed}");
        assert!(sent.len() >= sent_before);

        rig.run(random.random(40_000));
        let released = rig.microphones.release(0).unwrap();
        let reopened = rig.until(State::Open);
        assert!(reopened - released >= HOLD);
        assert!(reopened - released <= HOLD + 4 * LONGEST_BLOCK);
        rig.run(30_000);
        assert_eq!(drain(&mut session, &mut sent), Read::Lost);

        let restarted = rig.microphones.frame();
        let mut session = rig.tap.start(ALL).unwrap();
        let mut again = Vec::new();
        assert_eq!(rig.stream(&mut session, 50_000, &mut again), Read::Pending);
        let (first, last) = newest_frames(&rig, &again, restarted);
        assert!(first - 240 >= restarted && restarted > released);
        assert!(last < rig.microphones.frame());
    }
}

#[test]
fn the_retention_and_the_skip_follow_the_assumed_latency() {
    for latency_ms in [0, 70, 105, 110, 150] {
        for seed in 80..84 {
            let mut rig = Rig::assuming(latency_ms, seed, POLARITY, 0);
            rig.until(State::Open);
            let started = rig.microphones.frame();
            let mut session = rig.tap.start(ALL).unwrap();
            let mut sent = Vec::new();
            rig.stream(&mut session, 60_000, &mut sent);
            let (first, last) = newest_frames(&rig, &sent, started);
            let retention = policy(latency_ms).retention() as u64;
            assert!((started..started + 2 * LONGEST_BLOCK).contains(&(first - 240)));
            assert!(last <= rig.microphones.frame() - retention);

            let latency = u64::from(latency_ms) * FRAMES_PER_MS;
            let (pressed, _) = rig.microphones.press(latency);
            assert_eq!(rig.stream(&mut session, 60_000, &mut sent), Read::Lost);
            let (_, last) = newest_frames(&rig, &sent, started);
            assert!(last < pressed);
        }
    }
}

#[test]
fn a_looser_policy_is_refused() {
    let accepted = |change: fn(&mut Policy)| {
        let clock: Clock = Arc::new(|| 0);
        let switch = Microphones::new(Arc::clone(&clock), 1).switch();
        let mut policy = policy(SYNTHETIC_LATENCY_MS);
        change(&mut policy);
        Input::ul9(switch, POLARITY, 0, policy, clock).is_some()
    };
    assert!(accepted(|_| {}));
    assert!(accepted(|p| p.open_hold += 1));
    assert!(accepted(|p| p.max_reading_age -= 1));
    let looser: [fn(&mut Policy); 9] = [
        |p| p.rate = 48_000,
        |p| p.open_hold -= 1,
        |p| p.max_reading_age += 1,
        |p| p.max_reading_age = 0,
        |p| p.max_reading_lead += 1,
        |p| p.max_sync_error += 1,
        |p| p.assumed_switch_latency = 96_001,
        |p| p.suspect_zero_run += 1,
        |p| p.nonzero_while_muted += 1,
    ];
    for change in looser {
        assert!(!accepted(change));
    }
}

#[test]
fn a_switch_slower_than_assumed_leaks_and_the_reference_shows_it() {
    let mut rig = Rig::open(5);
    let started = rig.microphones.frame();
    let mut session = rig.tap.start(ALL).unwrap();
    let mut sent = Vec::new();
    rig.stream(&mut session, 60_000, &mut sent);
    let latency = 300 * FRAMES_PER_MS;
    let (pressed, _) = rig.microphones.press(latency);
    assert_eq!(rig.stream(&mut session, 60_000, &mut sent), Read::Lost);
    let (_, last) = newest_frames(&rig, &sent, started);
    let retention = policy(SYNTHETIC_LATENCY_MS).retention() as u64;
    assert!(last > pressed);
    assert!(last <= pressed + latency - retention);
    assert!(sent.iter().any(|&sample| sample > 20_000));
}

type Doubt = (&'static str, fn(&mut Rig), Option<Reason>);

fn doubts() -> Vec<Doubt> {
    vec![
        (
            "xrun",
            |rig| {
                rig.microphones.lose_frames(3000);
                rig.input.xrun();
            },
            Some(Reason::Gate(Closed::Xrun)),
        ),
        (
            "fault",
            |rig| {
                rig.input.fault();
            },
            Some(Reason::Gate(Closed::Fault)),
        ),
        (
            "unreported gap",
            |rig| {
                rig.microphones.lose_frames(3000);
                rig.step();
            },
            Some(Reason::Gate(Closed::Unsynced)),
        ),
        (
            "late anchor",
            |rig| {
                rig.microphones.mistime(40 * MS);
                rig.step();
            },
            Some(Reason::Gate(Closed::Unsynced)),
        ),
        (
            "anchor from the future",
            |rig| {
                let now = rig.now.load(Ordering::SeqCst);
                let captured = Captured {
                    mono_ns: now + MS,
                    uncertainty_ns: 0,
                };
                rig.input.block(&vec![vec![1; 96]; 6], captured);
            },
            Some(Reason::Clock),
        ),
        (
            "uncertain anchor",
            |rig| {
                let (block, captured) = rig.microphones.block();
                rig.now.store(captured.mono_ns, Ordering::SeqCst);
                let captured = Captured {
                    uncertainty_ns: 6 * MS,
                    ..captured
                };
                rig.input.block(&block, captured);
            },
            None,
        ),
        (
            "events lost",
            |rig| {
                rig.microphones.switch().lose_events();
                rig.step();
            },
            Some(Reason::Switch(Status::EventsLost)),
        ),
        (
            "switch unplugged",
            |rig| {
                rig.microphones.switch().unplug(50 * MS);
                rig.step();
            },
            None,
        ),
        (
            "missing channel",
            |rig| {
                let (mut block, captured) = rig.microphones.block();
                rig.now.store(captured.mono_ns, Ordering::SeqCst);
                block.pop();
                rig.input.block(&block, captured);
            },
            Some(Reason::Malformed),
        ),
        (
            "ragged block",
            |rig| {
                let (mut block, captured) = rig.microphones.block();
                rig.now.store(captured.mono_ns, Ordering::SeqCst);
                block[4].push(0);
                rig.input.block(&block, captured);
            },
            Some(Reason::Malformed),
        ),
        (
            "short pulse",
            |rig| {
                rig.microphones.press(0);
                rig.microphones.release(20);
                rig.run(2 * LONGEST_BLOCK);
            },
            None,
        ),
    ]
}

#[test]
fn every_doubt_closes_drops_holds_and_needs_a_new_start() {
    for (name, doubt, reason) in doubts() {
        for seed in 1..=8 {
            let mut rig = Rig::open(seed);
            let mut session = rig.tap.start(ALL).unwrap();
            rig.run(40_000);
            let at = rig.microphones.frame();
            doubt(&mut rig);
            assert!(
                matches!(rig.input.state(), State::Closed(_)),
                "{name}: {:?}",
                rig.input.state()
            );
            if let Some(reason) = reason {
                assert_eq!(rig.input.state(), State::Closed(reason), "{name}");
            }
            assert!(rig.tap.dropped() > 0, "{name}");
            let mut sent = Vec::new();
            assert_eq!(drain(&mut session, &mut sent), Read::Lost, "{name}");
            assert!(sent.is_empty(), "{name}");
            assert!(rig.tap.start(ALL).is_none(), "{name}");
            assert!(rig.until(State::Open) - at >= HOLD, "{name}");
            rig.run(40_000);
            assert_eq!(drain(&mut session, &mut sent), Read::Lost, "{name}");
            let restarted = rig.microphones.frame();
            let mut session = rig.tap.start(ALL).unwrap();
            rig.stream(&mut session, 30_000, &mut sent);
            let (first, _) = newest_frames(&rig, &sent, restarted);
            assert!(first - 240 >= restarted, "{name}");
        }
    }
}

#[test]
fn an_unverified_polarity_never_opens() {
    let mut rig = Rig::new(3, Polarity::Unverified, 0);
    for _ in 0..500 {
        let state = rig.step();
        assert!(matches!(state, State::Closed(_)));
        assert!(rig.tap.start(ALL).is_none());
    }
    assert_eq!(
        rig.input.state(),
        State::Closed(Reason::Switch(Status::PolarityUnverified))
    );
}

#[test]
fn the_wrong_polarity_stays_muted() {
    let mut rig = Rig::new(3, Polarity::SetMeansUnmuted, 0);
    rig.run(10 * HOLD);
    assert_eq!(
        rig.input.state(),
        State::Closed(Reason::Gate(Closed::Muted))
    );
}

#[test]
fn nothing_before_the_first_hold() {
    let mut rig = Rig::new(8, POLARITY, 0);
    assert!(rig.tap.start(ALL).is_none());
    assert!(rig.until(State::Open) >= HOLD);
}

#[test]
fn the_end_of_a_session_rearms_without_a_doubt() {
    for samples in [320, ALL] {
        let mut rig = Rig::open(21);
        let mut session = rig.tap.start(samples).unwrap();
        assert!(rig.tap.start(samples).is_none());
        let mut sent = Vec::new();
        let read = rig.stream(&mut session, 60_000, &mut sent);
        let expected = if samples == ALL {
            Read::Pending
        } else {
            Read::End
        };
        assert_eq!(read, expected);
        if samples != ALL {
            assert_eq!(sent.len(), samples);
        }
        let ended = rig.microphones.frame();
        drop(session);
        assert!(rig.tap.start(samples).is_none());
        loop {
            match rig.step() {
                State::Rearming => assert!(rig.tap.start(samples).is_none()),
                State::Open => break,
                state => panic!("{state:?}"),
            }
        }
        assert!(rig.microphones.frame() - ended >= HOLD);
        assert!(rig.tap.start(samples).is_some());
    }
}

#[test]
fn a_press_while_rearming_is_a_mute() {
    let mut rig = Rig::open(22);
    drop(rig.tap.start(ALL));
    assert_eq!(rig.step(), State::Rearming);
    rig.microphones.press(0);
    rig.until(State::Closed(Reason::Gate(Closed::Muted)));
}

#[test]
fn a_reader_that_stops_overflows_and_closes() {
    let mut rig = Rig::open(31);
    let started = rig.microphones.frame();
    let mut session = rig.tap.start(ALL).unwrap();
    rig.until(State::Closed(Reason::Overflow));
    let held = policy(SYNTHETIC_LATENCY_MS).retention() as u64 + 240 + CAPACITY as u64 * 6;
    let frames = rig.microphones.frame() - started;
    assert!((held..held + 3 * LONGEST_BLOCK).contains(&frames));
    assert_eq!(drain(&mut session, &mut Vec::new()), Read::Lost);
    assert!(rig.until(State::Open) - started >= frames + HOLD);
}

#[test]
fn a_stalled_capture_loses_the_queue() {
    let mut rig = Rig::open(32);
    let mut session = rig.tap.start(ALL).unwrap();
    rig.run(60_000);
    rig.now.fetch_add(99 * MS, Ordering::SeqCst);
    let mut chunk = [0; 32];
    assert_eq!(session.read(&mut chunk), Read::Samples);
    rig.now.fetch_add(MS, Ordering::SeqCst);
    assert_eq!(session.read(&mut chunk), Read::Lost);
    assert!(rig.tap.dropped() > 0);
    assert!(rig.tap.start(ALL).is_none());
    let at = rig.microphones.frame();
    assert!(matches!(rig.step(), State::Closed(_)));
    assert!(rig.until(State::Open) - at >= HOLD);
}

#[test]
fn a_start_inside_a_block_excludes_the_frames_before_it() {
    for seed in 40..60 {
        let mut rig = Rig::open(seed);
        let (block, captured) = rig.microphones.block();
        let before = rig.now.load(Ordering::SeqCst);
        let inside = before + (captured.mono_ns - before) / 2;
        rig.now.store(inside, Ordering::SeqCst);
        let started = frame_at(inside);
        let mut session = rig.tap.start(ALL).unwrap();
        rig.now.store(captured.mono_ns, Ordering::SeqCst);
        rig.input.block(&block, captured);
        let mut sent = Vec::new();
        rig.stream(&mut session, 40_000, &mut sent);
        let (first, _) = newest_frames(&rig, &sent, started);
        assert!(first - 240 >= started);
    }
}

#[test]
fn only_the_chosen_microphone_is_sent() {
    for microphone in 0..3 {
        let mut rig = Rig::new(61, POLARITY, microphone);
        let started = rig.until(State::Open);
        let mut session = rig.tap.start(ALL).unwrap();
        let mut sent = Vec::new();
        rig.stream(&mut session, 30_000, &mut sent);
        for channel in 0..6 {
            let found =
                Reference::new(channel).locate(&rig, &sent, started, started + 4 * LONGEST_BLOCK);
            assert_eq!(found.len(), usize::from(channel == microphone));
        }
    }
    let clock: Clock = Arc::new(|| 0);
    let switch = Microphones::new(Arc::clone(&clock), 1).switch();
    assert!(Input::ul9(switch, POLARITY, 3, policy(SYNTHETIC_LATENCY_MS), clock).is_none());
}

#[test]
fn dropping_the_input_closes_the_session() {
    let mut rig = Rig::open(71);
    let mut session = rig.tap.start(ALL).unwrap();
    rig.run(60_000);
    let Rig { input, tap, .. } = rig;
    drop(input);
    assert_eq!(drain(&mut session, &mut Vec::new()), Read::Lost);
    assert!(tap.start(ALL).is_none());
}
