use micprobe::{
    decimate::{VOICE_BETA, VOICE_CUTOFF_HZ, VOICE_TAPS, kaiser_lowpass},
    mute::{Closed, Event, Evidence, Policy, Profile},
    mute_sensor::Status,
};
use std::{
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use voice_input::{
    CAPACITY, Capture, Captured, Clock, EVENTS_KEPT, FRAME_BYTES, Input, MAX_LATENCY_MS,
    MAX_PERIOD_BYTES, MAX_PERIOD_FRAMES, Polarity, Read, Reason, Session, State, Tap, pcm,
    simulation::{
        LONGEST_BLOCK, Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, Switch, policy,
        sample,
    },
};

const MS: u64 = 1_000_000;
const FRAMES_PER_MS: u64 = 96;
const HOLD: u64 = 250 * FRAMES_PER_MS;
const LATENCY: u64 = SYNTHETIC_LATENCY_MS as u64 * FRAMES_PER_MS;
const CLOCK_ERROR: u64 = 5 * FRAMES_PER_MS;
const ALL: usize = usize::MAX;

struct Rig {
    now: Arc<AtomicU64>,
    switch_delay: Arc<AtomicU64>,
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
        let switch_delay = Arc::new(AtomicU64::new(0));
        let switch_clock: Clock = {
            let (now, delay) = (Arc::clone(&now), Arc::clone(&switch_delay));
            Arc::new(move || now.fetch_add(delay.swap(0, Ordering::SeqCst), Ordering::SeqCst))
        };
        let microphones = Microphones::new(switch_clock, seed);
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
            switch_delay,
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
        self.step_with(|_| {})
    }

    fn step_with(&mut self, released: impl FnOnce(&[f32])) -> State {
        let (block, captured) = self.microphones.block();
        self.now.fetch_max(
            self.microphones.timebase().ns(self.microphones.frame()),
            Ordering::SeqCst,
        );
        self.input.block_with(&block, captured, released)
    }

    fn step_with_slow_switch(&mut self, delay_ns: u64) -> (State, u64, bool) {
        self.switch_delay.store(delay_ns, Ordering::SeqCst);
        let mut called = false;
        let state = self.step_with(|_| called = true);
        let poll_started = self.microphones.timebase().ns(self.microphones.frame());
        assert_eq!(self.switch_delay.load(Ordering::SeqCst), 0);
        assert_eq!(self.now.load(Ordering::SeqCst), poll_started + delay_ns);
        (state, poll_started, called)
    }

    fn step_cut(&mut self) -> State {
        let (mut block, captured) = self.microphones.block();
        block.iter_mut().for_each(|channel| channel.fill(0));
        self.now.fetch_max(
            self.microphones.timebase().ns(self.microphones.frame()),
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

        let (pressed, edge) = rig.microphones.press(match seed % 5 {
            0 => 100 * FRAMES_PER_MS,
            1 => 105 * FRAMES_PER_MS,
            2 => 249 * FRAMES_PER_MS,
            3 => LATENCY,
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
fn a_restarted_session_has_nothing_captured_before_the_restart() {
    for seed in 1..=12 {
        let mut rig = Rig::open(seed);
        let mut session = rig.tap.start(ALL).unwrap();
        rig.run(50_000);
        let restarted = rig.microphones.frame();
        session.restart();
        assert_eq!(session.capture(), Capture::Running);
        let mut sent = Vec::new();
        assert_eq!(drain(&mut session, &mut sent), Read::Pending);
        assert!(sent.is_empty() && rig.tap.dropped() > 0);
        assert_eq!(rig.stream(&mut session, 50_000, &mut sent), Read::Pending);
        let (first, _) = newest_frames(&rig, &sent, restarted);
        assert!(first - 240 >= restarted);
        rig.microphones.press(0);
        assert_eq!(rig.stream(&mut session, 40_000, &mut sent), Read::Lost);
        session.restart();
        assert_eq!(drain(&mut session, &mut sent), Read::Lost);
    }
}

fn step_of(rig: &mut Rig, frames: u64) -> State {
    let (block, captured) = rig.microphones.block_of(frames);
    rig.now.fetch_add(1, Ordering::SeqCst);
    rig.now.fetch_max(
        rig.microphones.timebase().ns(rig.microphones.frame()),
        Ordering::SeqCst,
    );
    rig.input.block(&block, captured)
}

#[test]
fn a_restart_while_captured_frames_are_undelivered_keeps_only_what_follows_it() {
    const BLOCKS: [u64; 5] = [301, 509, 1013, 1499, 211];
    const FIR_SPAN: u64 = VOICE_TAPS as u64 - 1;
    for ppm in [-450, 0, 450] {
        for backlog_ms in [9, 35, 55] {
            for seed in 1..=5 {
                let case = format!("seed {seed} ppm {ppm} backlog {backlog_ms} ms");
                let mut rig = Rig::new(seed, POLARITY, 0);
                rig.microphones.drift(ppm);
                rig.until(State::Open);
                let mut session = rig.tap.start(ALL).expect(&case);
                rig.run(50_000);
                let last_read = rig.microphones.frame();
                let restarted = (last_read + backlog_ms * FRAMES_PER_MS).next_multiple_of(6) + seed;
                assert_ne!(restarted % 6, 0, "{case}");
                let restarted_ns = rig.microphones.timebase().ns(restarted);
                assert!(restarted_ns > rig.now.load(Ordering::SeqCst), "{case}");
                let dropped = rig.tap.dropped();
                rig.now.store(restarted_ns, Ordering::SeqCst);
                session.restart();
                assert!(rig.tap.dropped() > dropped, "{case}");
                assert_eq!(session.capture(), Capture::Running, "{case}");

                let mut sent = Vec::new();
                assert_eq!(drain(&mut session, &mut sent), Read::Pending, "{case}");
                assert!(sent.is_empty(), "{case}");
                let mut late = 0;
                let (before, after) = loop {
                    let before = rig.microphones.frame();
                    let state = step_of(&mut rig, BLOCKS[late % BLOCKS.len()]);
                    assert_eq!(state, State::Open, "{case}");
                    let after = rig.microphones.frame();
                    assert_eq!(drain(&mut session, &mut sent), Read::Pending, "{case}");
                    assert!(sent.is_empty(), "{case}");
                    if after > restarted {
                        break (before, after);
                    }
                    late += 1;
                    let now = rig.now.load(Ordering::SeqCst);
                    assert_eq!(now, restarted_ns + late as u64, "{case}");
                };
                assert!(late >= 1, "{case}");
                assert!(before < restarted && restarted < after, "{case}");

                let read = rig.stream(&mut session, 60_000, &mut sent);
                assert_eq!(read, Read::Pending, "{case}");
                assert!(!sent.is_empty(), "{case}");
                let from = last_read.saturating_sub(2 * LONGEST_BLOCK);
                let to = restarted + 4 * LONGEST_BLOCK;
                let found = Reference::new(0).locate(&rig, &sent, from, to);
                assert_eq!(found.len(), 1, "{found:?} {case}");
                let earliest = found[0] - FIR_SPAN;
                assert!(
                    earliest >= restarted,
                    "earliest {earliest} before restart {restarted} {case}"
                );
                assert!(
                    earliest - restarted <= CLOCK_ERROR + 12,
                    "earliest {earliest} late after restart {restarted} {case}"
                );
                let last = found[0] + 6 * (sent.len() as u64 - 1);
                let delay = rig.microphones.frame() - 1 - last;
                let retention = rig.input.retention_frames() as u64;
                assert!(
                    (retention..retention + 32 * 6).contains(&delay),
                    "{delay} {case}"
                );
            }
        }
    }
}

#[test]
fn a_restarted_session_still_ends_with_all_its_samples() {
    const SAMPLES: usize = 8000;
    let mut rig = Rig::open(88);
    let mut session = rig.tap.start(SAMPLES).unwrap();
    rig.run(70_000);
    assert_eq!(session.capture(), Capture::Over);
    session.restart();
    assert_eq!(session.capture(), Capture::Running);
    let restarted = rig.microphones.frame();
    while session.capture() == Capture::Running {
        rig.step();
    }
    assert_eq!(session.capture(), Capture::Over);
    let captured = rig.microphones.frame() - restarted;
    assert!(captured >= SAMPLES as u64 * 6, "{captured}");
    let mut sent = Vec::new();
    assert_eq!(rig.stream(&mut session, 60_000, &mut sent), Read::End);
    assert_eq!(sent.len(), SAMPLES);
    let (first, _) = newest_frames(&rig, &sent, restarted);
    assert!(first - 240 >= restarted);
}

#[test]
fn the_retention_and_the_skip_follow_the_assumed_latency() {
    for latency_ms in [0, 70, 105, 110, 249, 250, 251, 333] {
        for seed in 80..84 {
            let mut rig = Rig::assuming(latency_ms, seed, POLARITY, 0);
            rig.until(State::Open);
            let started = rig.microphones.frame();
            let mut session = rig.tap.start(ALL).unwrap();
            let mut sent = Vec::new();
            rig.stream(&mut session, 60_000, &mut sent);
            let (first, last) = newest_frames(&rig, &sent, started);
            let drifted = (u64::from(latency_ms) * 96 * 10_005).div_ceil(10_000);
            let retention = (9600 + drifted).next_multiple_of(6);
            assert_eq!(rig.input.retention_frames() as u64, retention);
            assert_eq!(rig.input.reference_offset() as u64, retention / 6);
            assert!((started..started + 2 * LONGEST_BLOCK).contains(&(first - 240)));
            let delay = rig.microphones.frame() - 1 - last;
            assert!((retention..retention + 32 * 6).contains(&delay), "{delay}");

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
    assert!(accepted(
        |p| p.profile = Profile::Synthetic { latency_ms: 0 }
    ));
    let looser: [fn(&mut Policy); 14] = [
        |p| p.rate = 48_000,
        |p| p.open_hold -= 1,
        |p| p.max_reading_age += 1,
        |p| p.max_reading_age = 0,
        |p| p.max_reading_lead += 1,
        |p| p.max_sync_error += 1,
        |p| p.max_anchor_lead += 1,
        |p| p.max_rate_error_ppm += 1,
        |p| {
            p.profile = Profile::Synthetic {
                latency_ms: MAX_LATENCY_MS + 1,
            }
        },
        |p| p.profile = Profile::Live(Evidence::NONE),
        |p| {
            p.profile = Profile::Live(Evidence {
                polarity: POLARITY,
                latency_bound_ms: NonZeroU32::new(250),
            })
        },
        |p| {
            p.profile = Profile::Simulated(Evidence {
                polarity: POLARITY,
                latency_bound_ms: NonZeroU32::new(250),
            })
        },
        |p| p.suspect_zero_run += 1,
        |p| p.nonzero_while_muted += 1,
    ];
    for change in looser {
        assert!(!accepted(change));
    }
}

#[test]
fn a_switch_slower_than_assumed_leaks_and_the_reference_shows_it() {
    let mut random = Microphones::new(Arc::new(|| 0), 7);
    for latency_ms in [251, 300, 350, 400, 600] {
        for seed in 1..=10 {
            let mut rig = Rig::open(seed);
            let started = rig.microphones.frame();
            let mut session = rig.tap.start(ALL).unwrap();
            let mut sent = Vec::new();
            rig.stream(&mut session, 50_000 + random.random(9000), &mut sent);
            let latency = latency_ms * FRAMES_PER_MS;
            let (pressed, _) = rig.microphones.press(latency);
            assert_eq!(rig.stream(&mut session, 70_000, &mut sent), Read::Lost);
            let (_, last) = newest_frames(&rig, &sent, started);
            let leaked = (last + 1).saturating_sub(pressed);
            assert!(leaked <= latency - LATENCY, "{latency_ms} {leaked}");
            let retention = rig.input.retention_frames() as u64;
            assert!(leaked <= latency.saturating_sub(retention));
            if latency_ms >= 400 {
                assert!(leaked > 0);
                assert!(leaked + LONGEST_BLOCK + 32 * 6 >= latency - retention);
            }
            if latency_ms == 600 {
                assert!(sent.iter().any(|&sample| sample > 20_000));
            }
        }
    }
}

#[test]
fn a_drift_inside_the_tolerance_keeps_the_bound() {
    for ppm in [-450, -200, 200, 450] {
        for seed in 1..=6 {
            let mut rig = Rig::new(seed, POLARITY, 0);
            rig.microphones.drift(ppm);
            let started = rig.until(State::Open);
            let mut session = rig.tap.start(ALL).unwrap();
            let mut sent = Vec::new();
            for _ in 0..6 {
                assert_eq!(rig.stream(&mut session, 96_000, &mut sent), Read::Pending);
                assert_eq!(rig.input.state(), State::Open);
            }
            let (pressed, edge) = rig.microphones.press(0);
            let edge_ns = rig.microphones.timebase().ns(edge);
            assert_eq!(rig.stream(&mut session, 40_000, &mut sent), Read::Lost);
            assert!(edge_ns <= rig.now.load(Ordering::SeqCst));
            let (_, last) = newest_frames(&rig, &sent, started);
            assert!(last < pressed);
            rig.microphones.release(0);
            rig.until(State::Open);

            let mut session = rig.tap.start(ALL).unwrap();
            let started = rig.microphones.frame();
            let mut sent = Vec::new();
            rig.stream(&mut session, 60_000, &mut sent);
            let late = 250 * u64::from(1_000_000_u32.saturating_add_signed(ppm)) * 96;
            let (pressed, _) = rig.microphones.press(late / 1_000_000);
            assert_eq!(rig.stream(&mut session, 40_000, &mut sent), Read::Lost);
            let (_, last) = newest_frames(&rig, &sent, started);
            assert!(last < pressed);
        }
    }
}

#[test]
fn a_drift_beyond_the_tolerance_closes_and_stays_closed() {
    for ppm in [-5000, -1000, -700, 700, 1000, 5000] {
        for seed in 1..=6 {
            let mut rig = Rig::open(seed);
            let mut session = rig.tap.start(ALL).unwrap();
            rig.run(50_000);
            rig.microphones.drift(ppm);
            let at = rig.microphones.frame();
            rig.until(State::Closed(Reason::Gate(Closed::Unsynced)));
            let budget = 4_000_000 / (u64::from(ppm.unsigned_abs()) - 500);
            assert!(rig.microphones.frame() - at <= budget + 2 * LONGEST_BLOCK);
            assert_eq!(drain(&mut session, &mut Vec::new()), Read::Lost);
            let to = rig.microphones.frame() + 10 * HOLD;
            while rig.microphones.frame() < to {
                let state = rig.step();
                assert!(
                    matches!(
                        state,
                        State::Closed(Reason::Gate(Closed::Unsynced | Closed::RateUnqualified))
                    ),
                    "{ppm} {state:?}"
                );
                assert!(rig.tap.start(ALL).is_none());
            }
            rig.microphones.drift(0);
            let at = rig.microphones.frame();
            assert!(rig.until(State::Open) >= at);
            assert_eq!(drain(&mut session, &mut Vec::new()), Read::Lost);
        }
    }
}

#[test]
fn small_losses_add_up_and_close() {
    for seed in 1..=10 {
        let mut rig = Rig::open(seed);
        let mut session = rig.tap.start(ALL).unwrap();
        rig.run(50_000);
        let mut lost = 0;
        while rig.input.state() == State::Open {
            rig.microphones.lose_frames(2);
            lost += 2;
            rig.step();
            assert!(lost <= 40, "{lost}");
        }
        assert_eq!(
            rig.input.state(),
            State::Closed(Reason::Gate(Closed::Unsynced))
        );
        assert_eq!(drain(&mut session, &mut Vec::new()), Read::Lost);
        let at = rig.microphones.frame();
        assert!(rig.until(State::Open) - at >= HOLD);
    }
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
            "empty period",
            |rig| {
                let (_, captured) = rig.microphones.block();
                rig.now.store(captured.mono_ns, Ordering::SeqCst);
                rig.input.period(&[], captured);
            },
            Some(Reason::Malformed),
        ),
        (
            "period cut inside a frame",
            |rig| {
                let (block, captured) = rig.microphones.block();
                rig.now.store(captured.mono_ns, Ordering::SeqCst);
                let bytes = interleave(&block);
                rig.input.period(&bytes[..bytes.len() - 4], captured);
            },
            Some(Reason::Malformed),
        ),
        (
            "period with a stray byte",
            |rig| {
                let (block, captured) = rig.microphones.block();
                rig.now.store(captured.mono_ns, Ordering::SeqCst);
                let mut bytes = interleave(&block);
                bytes.push(0);
                rig.input.period(&bytes, captured);
            },
            Some(Reason::Malformed),
        ),
        (
            "oversized period",
            |rig| {
                let (_, captured) = rig.microphones.block();
                rig.now.store(captured.mono_ns, Ordering::SeqCst);
                rig.input
                    .period(&vec![1; MAX_PERIOD_BYTES + FRAME_BYTES], captured);
            },
            Some(Reason::Malformed),
        ),
        (
            "period from the future",
            |rig| {
                let now = rig.now.load(Ordering::SeqCst);
                let captured = Captured {
                    mono_ns: now + MS,
                    uncertainty_ns: 0,
                };
                rig.input.period(&vec![1; 96 * FRAME_BYTES], captured);
            },
            Some(Reason::Clock),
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
            rig.stream(&mut session, 45_000, &mut sent);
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
        let started = rig.microphones.timebase().frame(inside);
        let mut session = rig.tap.start(ALL).unwrap();
        rig.now.store(captured.mono_ns, Ordering::SeqCst);
        rig.input.block(&block, captured);
        let mut sent = Vec::new();
        rig.stream(&mut session, 45_000, &mut sent);
        let (first, _) = newest_frames(&rig, &sent, started);
        assert!((started + CLOCK_ERROR..started + CLOCK_ERROR + 16).contains(&(first - 240)));
    }
}

#[test]
fn a_run_begins_at_its_start_also_when_the_clock_drifts() {
    for (seed, ppm) in [(81, 0), (82, 400), (83, -400), (84, 450), (85, -450)] {
        let mut rig = Rig::open(seed);
        rig.microphones.drift(ppm);
        rig.run(HOLD);
        for _ in 0..8 {
            let started = rig.microphones.frame();
            let mut session = rig.tap.start(ALL).unwrap();
            let mut sent = Vec::new();
            rig.stream(&mut session, 45_000, &mut sent);
            let (first, _) = newest_frames(&rig, &sent, started);
            assert!(
                (started + CLOCK_ERROR..started + CLOCK_ERROR + 16).contains(&(first - 240)),
                "{ppm} ppm"
            );
            drop(session);
            rig.until(State::Open);
        }
    }
}

#[test]
fn a_session_says_when_its_audio_is_captured() {
    const SAMPLES: usize = 8000;
    let mut rig = Rig::open(86);
    let mut session = rig.tap.start(SAMPLES).unwrap();
    let started = rig.microphones.frame();
    assert_eq!(session.capture(), Capture::Waiting);
    rig.step();
    assert_eq!(session.capture(), Capture::Running);
    let mut sent = Vec::new();
    while session.capture() == Capture::Running {
        assert_eq!(drain(&mut session, &mut sent), Read::Pending);
        rig.step();
    }
    let captured = rig.microphones.frame() - started;
    let wanted = SAMPLES as u64 * 6;
    assert!((wanted..wanted + CLOCK_ERROR + 240 + 16 + LONGEST_BLOCK).contains(&captured));
    assert_eq!(session.capture(), Capture::Over);
    assert!(sent.len() < SAMPLES);
    assert_eq!(rig.stream(&mut session, 60_000, &mut sent), Read::End);
    assert_eq!(sent.len(), SAMPLES);
    assert_eq!(session.capture(), Capture::Over);

    for lose in [
        |rig: &mut Rig| {
            rig.microphones.press(0);
            rig.until(State::Closed(Reason::Gate(Closed::Muted)));
        },
        |rig: &mut Rig| {
            rig.input.xrun();
        },
        |rig: &mut Rig| {
            rig.now.fetch_add(100 * MS, Ordering::SeqCst);
        },
    ] {
        let mut rig = Rig::open(87);
        let mut session = rig.tap.start(ALL).unwrap();
        rig.run(20_000);
        assert_eq!(session.capture(), Capture::Running);
        lose(&mut rig);
        assert_eq!(session.capture(), Capture::Lost);
        assert_eq!(drain(&mut session, &mut Vec::new()), Read::Lost);
    }
}

#[test]
fn a_stall_that_ends_unread_loses_the_queue_too() {
    let mut rig = Rig::open(88);
    let mut session = rig.tap.start(ALL).unwrap();
    rig.run(60_000);
    assert_eq!(rig.tap.dropped(), 0);
    rig.now.fetch_add(150 * MS, Ordering::SeqCst);
    rig.step();
    assert!(rig.input.state() != State::Open);
    assert!(rig.tap.dropped() > 0);
    assert_eq!(drain(&mut session, &mut Vec::new()), Read::Lost);
    rig.run(HOLD / 2);
    assert!(rig.tap.start(ALL).is_none());
}

#[test]
fn a_switch_state_older_than_the_limit_closes_an_idle_listener() {
    for delay_ns in [100 * MS, 150 * MS] {
        let mut rig = Rig::open(89);
        rig.run(60_000);
        assert_eq!(rig.input.state(), State::Open);
        let (state, _, called) = rig.step_with_slow_switch(delay_ns);
        assert_eq!(state, State::Closed(Reason::Clock));
        assert!(!called);
        assert!(rig.tap.start(ALL).is_none());
        let closed = rig.microphones.frame();
        assert!(rig.until(State::Open) - closed >= HOLD);
        assert!(rig.tap.start(ALL).is_some());
    }
}

#[test]
fn a_switch_state_older_than_the_limit_loses_the_session_and_its_queue() {
    for delay_ns in [100 * MS, 150 * MS] {
        let mut rig = Rig::open(90);
        let mut session = rig.tap.start(ALL).unwrap();
        rig.run(60_000);
        assert_eq!(rig.input.state(), State::Open);
        assert_eq!(rig.tap.dropped(), 0);
        let (state, _, called) = rig.step_with_slow_switch(delay_ns);
        assert_eq!(state, State::Closed(Reason::Clock));
        assert!(!called);
        assert!(rig.tap.dropped() > 0);
        assert_eq!(session.capture(), Capture::Lost);
        let mut sent = Vec::new();
        assert_eq!(drain(&mut session, &mut sent), Read::Lost);
        assert!(sent.is_empty());
        assert!(rig.tap.start(ALL).is_none());
        let closed = rig.microphones.frame();
        assert!(rig.until(State::Open) - closed >= HOLD);
        assert_eq!(drain(&mut session, &mut sent), Read::Lost);
        assert!(rig.tap.start(ALL).is_some());
    }
}

#[test]
fn a_start_is_refused_once_the_switch_poll_began_100_ms_ago() {
    for (since_poll_ns, accepted) in [(100 * MS - 1, true), (100 * MS, false)] {
        let mut rig = Rig::open(91);
        let (state, poll_started, called) = rig.step_with_slow_switch(50 * MS);
        assert_eq!(state, State::Open);
        assert!(called);
        rig.now
            .store(poll_started + since_poll_ns, Ordering::SeqCst);
        assert_eq!(rig.tap.start(ALL).is_some(), accepted, "{since_poll_ns}");
    }
}

#[test]
fn only_the_chosen_microphone_is_sent() {
    for microphone in 0..3 {
        let mut rig = Rig::new(61, POLARITY, microphone);
        let started = rig.until(State::Open);
        let mut session = rig.tap.start(ALL).unwrap();
        let mut sent = Vec::new();
        rig.stream(&mut session, 45_000, &mut sent);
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

#[test]
fn a_reader_that_pauses_gets_every_sample_in_order_or_nothing() {
    for seed in 1..=10 {
        let mut rig = Rig::open(seed);
        let started = rig.microphones.frame();
        let mut session = rig.tap.start(ALL).unwrap();
        let mut sent = Vec::new();
        for _ in 0..12 {
            let pause = rig.microphones.random(90_000);
            rig.run(pause);
            assert_eq!(drain(&mut session, &mut sent), Read::Pending);
        }
        newest_frames(&rig, &sent, started);
        rig.until(State::Closed(Reason::Overflow));
        let before = sent.len();
        assert_eq!(drain(&mut session, &mut sent), Read::Lost);
        assert_eq!(sent.len(), before);
        assert!((1..=CAPACITY as u64).contains(&rig.tap.dropped()));
        rig.until(State::Open);
        assert_eq!(drain(&mut session, &mut sent), Read::Lost);
    }
}

#[test]
fn runs_one_after_another_never_share_a_sample() {
    let mut rig = Rig::open(77);
    let mut newest = 0;
    for _ in 0..20 {
        let started = rig.microphones.frame();
        let mut session = rig.tap.start(ALL).unwrap();
        let mut sent = Vec::new();
        let frames = 40_000 + rig.microphones.random(20_000);
        assert_eq!(rig.stream(&mut session, frames, &mut sent), Read::Pending);
        let (first, last) = newest_frames(&rig, &sent, started);
        assert!(first - 240 >= started && first - 240 > newest);
        newest = last;
        drop(session);
        rig.until(State::Open);
    }
}

#[test]
fn a_frame_and_its_time_name_each_other() {
    let mut microphones = Microphones::new(Arc::new(|| 0), 3);
    for ppm in [0, 450, -450, 2000, -2000] {
        microphones.drift(ppm);
        let timebase = microphones.timebase();
        for _ in 0..2000 {
            microphones.block();
            let frame = microphones.frame();
            assert_eq!(timebase.frame(timebase.ns(frame)), frame);
        }
    }
}

#[test]
fn a_listener_gets_released_samples_of_an_open_input_and_nothing_else() {
    for seed in 1..=10 {
        let mut rig = Rig::open(seed);
        rig.run(60_000);
        let started = rig.microphones.frame();
        let mut heard = Vec::new();
        let mut closed_blocks = 0;
        let mut listen = |rig: &mut Rig, frames: u64| {
            let to = rig.microphones.frame() + frames;
            let mut heard = Vec::new();
            while rig.microphones.frame() < to {
                let mut called = false;
                let state = rig.step_with(|samples| {
                    called = true;
                    heard.extend(samples.iter().map(|&sample| pcm(sample)));
                });
                assert_eq!(called, state == State::Open);
                closed_blocks += u32::from(!called);
            }
            heard
        };
        heard.extend(listen(&mut rig, 60_000));
        let (pressed, _) = rig.microphones.press(LATENCY);
        heard.extend(listen(&mut rig, LATENCY + 20_000));
        assert!(matches!(rig.input.state(), State::Closed(_)));
        rig.microphones.release(0).unwrap();
        assert!(listen(&mut rig, HOLD - LONGEST_BLOCK).is_empty());
        assert!(closed_blocks > 0);
        let retained = 2 * LATENCY;
        let found = Reference::new(0).locate(&rig, &heard, started - retained, started);
        assert_eq!(found.len(), 1);
        let last = found[0] + 6 * (heard.len() as u64 - 1);
        assert!(last < pressed, "{last} {pressed}");
    }
}

#[test]
fn speech_is_added_to_the_microphones_and_ends() {
    let mut microphones = Microphones::new(Arc::new(|| 0), 1);
    let (from, to) = microphones.say(vec![600; 1000].into());
    assert_eq!((from, to), (0, 6000));
    while microphones.frame() < 2 * to {
        let first = microphones.frame();
        let (block, _) = microphones.block();
        for (channel, samples) in block.iter().enumerate() {
            for (frame, &value) in (first..).zip(samples) {
                let spoken = value - sample(frame, channel, false);
                let expected = if channel < 3 && frame < to - 6 {
                    600 * 65_532
                } else {
                    0
                };
                assert!(
                    spoken == expected || channel < 3 && (to - 6..to).contains(&frame),
                    "{channel} {frame} {spoken}"
                );
            }
        }
    }
}

#[test]
fn the_gate_history_of_a_long_lived_input_stays_bounded() {
    let mut rig = Rig::open(81);
    let mut recorded = 0;
    let mut closures = rig.input.closures();
    let mut newest = 0;
    for cycle in 0..200 {
        let mut session = rig.tap.start(ALL).unwrap();
        let mut sent = Vec::new();
        rig.stream(&mut session, 45_000, &mut sent);
        assert!(!sent.is_empty(), "{cycle}");
        drop(session);
        rig.until(State::Open);
        if cycle % 3 == 1 {
            let mut state = rig.step_cut();
            while state == State::Open {
                state = rig.step_cut();
            }
            assert_eq!(
                state,
                State::Closed(Reason::Gate(Closed::SuspectCut)),
                "{cycle}"
            );
            assert!(rig.tap.start(ALL).is_none());
            rig.until(State::Open);
        }
        if cycle % 2 == 0 {
            rig.microphones.press(0);
            rig.until(State::Closed(Reason::Gate(Closed::Muted)));
            assert!(rig.tap.start(ALL).is_none());
            rig.microphones.release(0).unwrap();
            rig.until(State::Open);
        }
        let events = rig.input.events();
        assert!(events.len() <= EVENTS_KEPT, "{cycle}: {}", events.len());
        recorded = events.len() as u64 + rig.input.events_dropped();
        assert!(rig.input.closures() > closures, "{cycle}");
        closures = rig.input.closures();
        let last = events.last().unwrap();
        let frame = match *last {
            Event::Opened { frame }
            | Event::Closed { frame, .. }
            | Event::SuspectCut { frame }
            | Event::PartialCut { frame, .. }
            | Event::NonZeroWhileMuted { frame } => frame,
        };
        assert!(frame >= newest, "{cycle}");
        newest = frame;
    }
    assert!(recorded > 2 * EVENTS_KEPT as u64, "{recorded}");
    assert!(rig.input.events_dropped() > EVENTS_KEPT as u64);
    assert_eq!(rig.input.events().len(), EVENTS_KEPT);
    assert!(closures >= 200 + 66 + 100);
    let mut session = rig.tap.start(ALL).unwrap();
    let mut sent = Vec::new();
    rig.stream(&mut session, 45_000, &mut sent);
    assert!(!sent.is_empty());
}

fn interleave(block: &[Vec<i32>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for frame in 0..block[0].len() {
        for channel in block {
            bytes.extend_from_slice(&channel[frame].to_le_bytes());
        }
    }
    bytes
}

#[derive(Clone, Copy)]
enum Path {
    Planar,
    Period(fn(&[Vec<i32>]) -> Vec<u8>),
}

#[derive(Debug, PartialEq)]
struct Outcome {
    states: Vec<State>,
    heard: Vec<f32>,
    sent: Vec<i16>,
    events: Vec<Event>,
    closures: u64,
    dropped: u64,
}

fn scenario(microphone: usize, edit: fn(&mut [Vec<i32>]), path: Path) -> Outcome {
    let mut rig = Rig::new(91, POLARITY, microphone);
    let mut states = Vec::new();
    let mut heard = Vec::new();
    let mut sent = Vec::new();
    let mut session: Option<Session> = None;
    for index in 0..2600 {
        match index {
            900 | 1700 => session = Some(rig.tap.start(ALL).unwrap()),
            1200 => {
                rig.microphones.press(LATENCY);
            }
            1300 => {
                rig.microphones.release(0).unwrap();
            }
            2000 => session = None,
            1450 => {
                rig.microphones.say(vec![600; 3000].into());
            }
            2300 => {
                rig.microphones.lose_frames(500);
                states.push(rig.input.xrun());
            }
            _ => {}
        }
        let (mut block, captured) = rig.microphones.block();
        edit(&mut block);
        rig.now.fetch_max(
            rig.microphones.timebase().ns(rig.microphones.frame()),
            Ordering::SeqCst,
        );
        let released = |samples: &[f32]| heard.extend_from_slice(samples);
        states.push(match path {
            Path::Planar => rig.input.block_with(&block, captured, released),
            Path::Period(encode) => rig.input.period_with(&encode(&block), captured, released),
        });
        if let Some(session) = &mut session {
            drain(session, &mut sent);
        }
    }
    assert!(rig.input.closures() > 0);
    Outcome {
        states,
        heard,
        sent,
        events: rig.input.events().to_vec(),
        closures: rig.input.closures(),
        dropped: rig.tap.dropped(),
    }
}

fn untouched(_: &mut [Vec<i32>]) {}

fn extremes(block: &mut [Vec<i32>]) {
    for (channel, samples) in block.iter_mut().enumerate() {
        for (index, sample) in samples.iter_mut().enumerate() {
            match (index + channel) % 41 {
                0 => *sample = i32::MIN,
                1 => *sample = i32::MAX,
                2 => *sample = -1,
                3 => *sample = 1,
                _ => {}
            }
        }
    }
}

fn loud_where_nothing_is_wired(block: &mut [Vec<i32>]) {
    for (channel, samples) in block.iter_mut().enumerate().skip(3) {
        for (index, sample) in samples.iter_mut().enumerate() {
            *sample = if (index / 7 + channel) % 2 == 0 {
                i32::MAX
            } else {
                i32::MIN
            };
        }
    }
}

fn other_microphones_changed(microphone: usize) -> fn(&mut [Vec<i32>]) {
    match microphone {
        0 => |block| rewrite(block, &[1, 2]),
        1 => |block| rewrite(block, &[0, 2]),
        _ => |block| rewrite(block, &[0, 1]),
    }
}

fn rewrite(block: &mut [Vec<i32>], channels: &[usize]) {
    for &channel in channels {
        for sample in &mut block[channel] {
            *sample = (sample.wrapping_mul(-3) | 1).wrapping_add(channel as i32);
        }
    }
}

fn big_endian(block: &[Vec<i32>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for frame in 0..block[0].len() {
        for channel in block {
            bytes.extend_from_slice(&channel[frame].to_be_bytes());
        }
    }
    bytes
}

fn first_two_slots_swapped(block: &[Vec<i32>]) -> Vec<u8> {
    let mut swapped = block.to_vec();
    swapped.swap(0, 1);
    interleave(&swapped)
}

fn one_channel_after_another(block: &[Vec<i32>]) -> Vec<u8> {
    block
        .iter()
        .flatten()
        .flat_map(|sample| sample.to_le_bytes())
        .collect()
}

#[test]
fn a_period_gives_the_planar_pipelines_samples_states_and_history() {
    for microphone in 0..3 {
        for edit in [untouched, extremes] {
            let planar = scenario(microphone, edit, Path::Planar);
            let period = scenario(microphone, edit, Path::Period(interleave));
            assert!(planar.heard.len() > 100_000);
            assert!(planar.sent.len() > 10_000);
            assert!(
                planar
                    .states
                    .contains(&State::Closed(Reason::Gate(Closed::Muted)))
            );
            assert!(planar.states.contains(&State::Rearming));
            assert!(
                planar
                    .states
                    .contains(&State::Closed(Reason::Gate(Closed::Xrun)))
            );
            assert!(planar.dropped > 0);
            assert_eq!(period, planar, "{microphone}");
        }
    }
}

#[test]
fn only_the_chosen_slot_of_a_period_is_heard() {
    for microphone in 0..3 {
        let planar = scenario(microphone, untouched, Path::Planar);
        for edit in [
            loud_where_nothing_is_wired,
            other_microphones_changed(microphone),
        ] {
            let period = scenario(microphone, edit, Path::Period(interleave));
            assert_eq!(period.states, planar.states, "{microphone}");
            assert_eq!(period.heard, planar.heard, "{microphone}");
            assert_eq!(period.sent, planar.sent, "{microphone}");
        }
    }
}

#[test]
fn a_period_with_the_wrong_byte_order_or_slot_order_is_not_the_planar_audio() {
    let planar = scenario(0, untouched, Path::Planar);
    assert_eq!(
        scenario(0, untouched, Path::Period(interleave)).heard,
        planar.heard
    );
    for encode in [
        big_endian,
        first_two_slots_swapped,
        one_channel_after_another,
    ] {
        let wrong = scenario(0, untouched, Path::Period(encode));
        assert_ne!(wrong.heard, planar.heard);
        assert!(wrong.sent != planar.sent);
    }
}

#[test]
fn a_period_may_hold_as_many_frames_as_the_bound_and_not_one_more() {
    let mut rig = Rig::open(95);
    let mut session = rig.tap.start(ALL).unwrap();
    let mut heard = 0;
    for _ in 0..3 {
        let (block, captured) = rig.microphones.block_of(MAX_PERIOD_FRAMES as u64);
        rig.now.store(captured.mono_ns, Ordering::SeqCst);
        let bytes = interleave(&block);
        assert_eq!(bytes.len(), MAX_PERIOD_BYTES);
        let state = rig
            .input
            .period_with(&bytes, captured, |samples| heard += samples.len());
        assert_eq!(state, State::Open);
    }
    assert_eq!(heard, 3 * MAX_PERIOD_FRAMES / 6);
    drain(&mut session, &mut Vec::new());
    let (block, captured) = rig.microphones.block_of(MAX_PERIOD_FRAMES as u64 + 1);
    rig.now.store(captured.mono_ns, Ordering::SeqCst);
    let state = rig.input.period_with(&interleave(&block), captured, |_| {
        panic!("a rejected period is not released")
    });
    assert_eq!(state, State::Closed(Reason::Malformed));
    assert_eq!(drain(&mut session, &mut Vec::new()), Read::Lost);
    assert!(rig.tap.start(ALL).is_none());
}

#[test]
fn a_rejected_period_releases_nothing_and_drops_the_queue() {
    let mut rig = Rig::open(96);
    let mut session = rig.tap.start(ALL).unwrap();
    rig.run(60_000);
    assert!(rig.tap.dropped() == 0);
    let (block, captured) = rig.microphones.block();
    rig.now.store(captured.mono_ns, Ordering::SeqCst);
    let bytes = interleave(&block);
    let state = rig
        .input
        .period_with(&bytes[..bytes.len() - 1], captured, |_| {
            panic!("a rejected period is not released")
        });
    assert_eq!(state, State::Closed(Reason::Malformed));
    assert!(rig.tap.dropped() > 0);
    let mut sent = Vec::new();
    assert_eq!(drain(&mut session, &mut sent), Read::Lost);
    assert!(sent.is_empty());
    let at = rig.microphones.frame();
    assert!(rig.until(State::Open) - at >= HOLD);
}

#[test]
fn a_scheduled_switch_edge_follows_poll_time_even_with_audio_queued() {
    let mut rig = Rig::open(37);
    let mut session = rig.tap.start(16_000).unwrap();
    let at = rig.now.load(Ordering::SeqCst) + 250 * MS;
    rig.microphones.switch().schedule_edge(at, true);
    for _ in 0..11 {
        let (block, end) = rig.microphones.block_of(1920);
        rig.now.store(end.mono_ns, Ordering::SeqCst);
        assert_eq!(rig.input.block(&block, end), State::Open);
    }
    let (block, end) = rig.microphones.block_of(960);
    assert!(end.mono_ns < at);
    rig.now.store(at - 1, Ordering::SeqCst);
    assert_eq!(rig.input.block(&block, end), State::Open);
    let (block, end) = rig.microphones.block_of(960);
    assert!(end.mono_ns < at);
    rig.now.store(at, Ordering::SeqCst);
    assert_eq!(
        rig.input
            .block_with(&block, end, |_| panic!("released at mute")),
        State::Closed(Reason::Gate(Closed::Muted))
    );
    assert_eq!(session.read(&mut [0; 1]), Read::Lost);
    assert!(rig.tap.start(1).is_none());
}

#[test]
fn the_listener_cannot_extend_the_switch_reading() {
    for delay in [100 * MS - 1, 100 * MS, 150 * MS] {
        let mut rig = Rig::open(97);
        let clock = rig.now.clone();
        let state = rig.step_with(|_| {
            clock.fetch_add(delay, Ordering::SeqCst);
        });
        if delay < 100 * MS {
            assert_eq!(state, State::Open);
            assert!(rig.tap.start(ALL).is_some());
        } else {
            assert_eq!(state, State::Closed(Reason::Clock));
            assert_eq!(rig.input.state(), state);
            assert!(rig.tap.start(ALL).is_none());
            let closed = rig.microphones.frame();
            assert!(rig.until(State::Open) - closed >= HOLD);
        }
    }
}

#[test]
fn an_expired_callback_discards_the_queue_before_returning() {
    let mut rig = Rig::open(98);
    let mut session = rig.tap.start(ALL).unwrap();
    rig.run(60_000);
    let clock = rig.now.clone();
    let state = rig.step_with(|_| {
        clock.fetch_add(100 * MS, Ordering::SeqCst);
    });
    assert!(rig.tap.dropped() > 0);
    assert_eq!(state, State::Closed(Reason::Clock));
    assert_eq!(session.capture(), Capture::Lost);
    assert_eq!(session.read(&mut [0; 1]), Read::Lost);
}

#[test]
fn a_stall_seen_during_the_callback_is_not_forgotten() {
    let mut rig = Rig::open(99);
    let clock = rig.now.clone();
    let tap = rig.tap.clone();
    let state = rig.step_with(|_| {
        let saved = clock.fetch_add(100 * MS, Ordering::SeqCst);
        assert!(tap.start(ALL).is_none());
        clock.store(saved, Ordering::SeqCst);
    });
    assert_eq!(state, State::Closed(Reason::Clock));
    assert!(rig.tap.start(ALL).is_none());
}

const PRE_ROLL: usize = 4000;

fn hear(rig: &mut Rig, frames: u64) -> Vec<i16> {
    let to = rig.microphones.frame() + frames;
    let tap = rig.tap.clone();
    let mut heard = Vec::new();
    while rig.microphones.frame() < to {
        rig.step_with(|samples| {
            tap.remember(samples);
            heard.extend(samples.iter().map(|&sample| pcm(sample)));
        });
    }
    heard
}

fn first_frame_after_silence(rig: &Rig, samples: &[i16], drained_at: u64) -> u64 {
    let silent = samples.iter().take_while(|&&sample| sample == 0).count();
    let settled = &samples[silent + VOICE_TAPS / 6..];
    let retention = policy(SYNTHETIC_LATENCY_MS).retention() as u64;
    let newest = drained_at - retention;
    let reference = Reference::new(0);
    let tail = &settled[settled.len() - 16..];
    let earliest = newest.saturating_sub(4 * LONGEST_BLOCK);
    let found = reference.locate(rig, tail, earliest, newest);
    assert_eq!(found.len(), 1, "{found:?}");
    let first = found[0] - 6 * (settled.len() as u64 - 16);
    assert_eq!(reference.locate(rig, settled, first, first + 1), [first]);
    first - VOICE_TAPS as u64
}

#[test]
fn a_session_with_history_is_one_stretch_from_the_history_to_the_live_samples() {
    let mut random = Microphones::new(Arc::new(|| 0), 7);
    for seed in 1..=20 {
        let mut rig = Rig::open(seed);
        rig.run(60_000);
        rig.tap.keep_history(PRE_ROLL);
        let heard = hear(&mut rig, 4_000 + random.random(50_000));
        let kept = heard.len().min(PRE_ROLL);
        let after = random.random(kept as u64) as usize;
        let (mut session, before) = rig.tap.start_with_history(ALL, after).unwrap();
        assert_eq!(before, kept - after);
        assert_eq!(session.queued(), kept);
        assert_eq!(session.capture(), Capture::Running);
        assert!(rig.tap.start_with_history(ALL, 0).is_none());
        let mut sent = Vec::new();
        assert_eq!(rig.stream(&mut session, 40_000, &mut sent), Read::Pending);
        assert!(sent.len() > kept + 5_000);
        assert_eq!(sent[..kept], heard[heard.len() - kept..]);
        first_frame_after_silence(&rig, &sent, rig.microphones.frame());
    }
}

#[test]
fn history_never_holds_a_sample_captured_between_a_press_and_the_reopening() {
    let mut random = Microphones::new(Arc::new(|| 0), 98);
    let mut leaving = 0;
    for seed in 1..=60 {
        let mut rig = Rig::open(seed);
        rig.run(60_000);
        rig.tap.keep_history(PRE_ROLL);
        hear(&mut rig, 10_000 + random.random(20_000));
        let (pressed, _) = rig.microphones.press(match seed % 4 {
            0 => 0,
            1 => 100 * FRAMES_PER_MS,
            2 => LATENCY,
            _ => random.random(LATENCY + 1),
        });
        let mut sent = Vec::new();
        let mut drained_at = 0;
        let mut opened = None;
        let to = rig.microphones.frame() + LATENCY + 20_000;
        let detect = rig.microphones.frame() + random.random(LATENCY);
        while rig.microphones.frame() < to {
            hear(&mut rig, 1);
            if opened.is_none() && rig.microphones.frame() >= detect {
                opened = rig.tap.start_with_history(ALL, 0);
            }
            if let Some((session, _)) = &mut opened {
                let had = sent.len();
                drain(session, &mut sent);
                if sent.len() > had {
                    drained_at = rig.microphones.frame();
                }
            }
        }
        assert!(matches!(rig.input.state(), State::Closed(_)));
        assert!(rig.tap.start_with_history(ALL, 0).is_none());
        if !sent.is_empty() {
            leaving += 1;
            let first = first_frame_after_silence(&rig, &sent, drained_at);
            let last = first + VOICE_TAPS as u64 + 6 * (sent.len() as u64 - 41);
            assert!(last < pressed, "{last} {pressed}");
        }
        drop(opened);
        rig.run(random.random(40_000));
        let released = rig.microphones.release(0).unwrap();
        while rig.input.state() != State::Open {
            assert!(rig.tap.start_with_history(ALL, 0).is_none());
            hear(&mut rig, 1);
        }
        let mut kept = 1;
        while kept < PRE_ROLL {
            kept += hear(&mut rig, 1).len();
        }
        hear(&mut rig, random.random(24_000));
        let (mut session, _) = rig.tap.start_with_history(ALL, 0).unwrap();
        let mut again = Vec::new();
        drain(&mut session, &mut again);
        if again.iter().filter(|&&sample| sample != 0).count() > 100 {
            let first = first_frame_after_silence(&rig, &again, rig.microphones.frame());
            assert!(first >= released, "{first} {released}");
        }
    }
    assert!(leaving > 20, "{leaving}");
}

#[test]
fn every_doubt_erases_the_history() {
    for (name, doubt, _) in doubts() {
        for seed in 1..=4 {
            let mut rig = Rig::open(seed);
            rig.tap.keep_history(PRE_ROLL);
            hear(&mut rig, 40_000);
            let at = rig.microphones.frame();
            doubt(&mut rig);
            assert!(rig.tap.start_with_history(ALL, 0).is_none(), "{name}");
            rig.until(State::Open);
            assert!(rig.tap.start_with_history(ALL, 0).is_none(), "{name}");
            hear(&mut rig, 35_000 + 1_500 * seed);
            let (mut session, _) = rig.tap.start_with_history(ALL, 0).unwrap();
            let mut sent = Vec::new();
            drain(&mut session, &mut sent);
            assert_eq!(sent[0], 0, "{name}");
            let first = first_frame_after_silence(&rig, &sent, rig.microphones.frame());
            assert!(first >= at, "{name}");
        }
    }
}
