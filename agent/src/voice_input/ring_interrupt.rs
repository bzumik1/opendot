use super::{ring_wake::Consumer, *};
use crate::{
    encrypted_loop::{monotonic, timed_stream},
    ring_monitor::{CHECK, Monitor, RETRY, Request},
    voice::{Confirmation, EVENT_RESPONSE, Link, RUN_RESPONSE},
};
use opendot_peripherals::{health::STABLE, scene};

const PING_RESPONSE: u32 = 8;
const RUN_END: u64 = 2;
const BLUE: Request = Request::Show(scene::Voice::Ready);

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn ul9_timed_ring_mute() {
    exercise_ring(Stop::MuteDuringShow);
    exercise_ring(Stop::MuteWhileStreaming);
}

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn ul9_timed_ring_failure() {
    exercise_ring(Stop::FailedShow);
    exercise_ring(Stop::FailedRefresh);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    MuteDuringShow,
    MuteWhileStreaming,
    FailedShow,
    FailedRefresh,
}

fn transfer(monitor: &mut Monitor, voice: &Voice, at: Instant, expected: Request, ok: bool) {
    let mut requests = Vec::new();
    monitor.step(voice, at, |request| {
        requests.push(request);
        ok
    });
    assert_eq!(requests, [expected]);
}

fn stable_probes(monitor: &mut Monitor, voice: &Voice, start: Instant) -> Instant {
    let mut at = start;
    while at < start + STABLE {
        transfer(monitor, voice, at, Request::Probe, true);
        assert!(!voice.status().ready);
        assert!(voice.listening().is_none());
        assert_eq!(voice.start(1), Err(Refused::Signalling));
        at += CHECK;
    }
    transfer(monitor, voice, at, Request::Probe, true);
    assert!(voice.status().ready);
    assert!(voice.listening().is_some());
    at
}

fn begin_run(
    voice: &Voice,
    link: &Link<'_>,
    consumer: &mut Consumer,
    next: &mut impl FnMut() -> State,
) -> u32 {
    let samples = consumer.samples.len();
    let requests = consumer.requests.len();
    voice.start(MAX_FRAMES).unwrap();
    voice.step(link.id, consumer).unwrap();
    assert_eq!(consumer.requests.len(), requests + 1);
    assert!(!consumer.requests[requests].is_empty());
    link.receive(RUN_RESPONSE, &[]).unwrap();

    for _ in 0..7 {
        assert_eq!(next(), State::Open);
        voice.step(link.id, consumer).unwrap();
        assert_eq!(voice.status().phase, "streaming");
        assert!(!voice.is_confirmed());
        assert_eq!(consumer.samples.len(), samples);
    }
    assert_eq!(voice.status().capture, Captures::Running);
    voice.status().run
}

fn receive_pcm(
    voice: &Voice,
    link: &Link<'_>,
    consumer: &mut Consumer,
    next: &mut impl FnMut() -> State,
    reads: usize,
) {
    let samples = consumer.samples.len();
    voice.step(link.id, consumer).unwrap();
    assert_eq!(consumer.samples.len(), samples);
    for _ in 0..reads {
        assert_eq!(next(), State::Open);
        voice.step(link.id, consumer).unwrap();
        assert_eq!(voice.status().phase, "streaming");
        if consumer.samples.len() > samples {
            return;
        }
    }
    panic!("no PCM after blue confirmation");
}

fn exercise_ring(stop: Stop) {
    const PERIOD: usize = voice_input::alsa::PERIOD;
    let clock = monotonic();
    let microphones = Microphones::new(clock.clone(), SEED);
    let switch = microphones.switch();
    let (input, tap) = Input::ul9(switch.clone(), POLARITY, 0, policy(250), clock.clone()).unwrap();
    let source_tap = tap.clone();
    let voice = Arc::new(Voice::with_source(
        Timing {
            answer: Duration::from_secs(5),
            ..Timing::default()
        },
        Box::new(move |frames| {
            let session = source_tap.start(frames as usize * FRAME_SAMPLES)?;
            Some(Box::new(TapSource(session)))
        }),
    ));
    voice.set_ring(false);
    let link = subscribe(&voice);
    let mut capture = Capture {
        voice: voice.clone(),
        real: clock.clone(),
        clock: clock.clone(),
        stepped: None,
        microphones,
        seen: input.state(),
        input,
        tap,
        listener: None,
        speech: Vec::new(),
        blocks: Blocks::default(),
    };

    let reads =
        (capture.tap.skipped_samples_since(0) + FRAME_SAMPLES).div_ceil(PERIOD / ul9::FACTOR) + 1;
    let mut monitor = Monitor::default();
    let mut consumer = Consumer::default();
    timed_stream(&ul9::source(), |read| {
        let mut buffer = vec![0; PERIOD * voice_input::FRAME_BYTES];
        let mut next = || {
            let end = read(&mut buffer);
            capture.microphones.lose_frames(PERIOD as u64);
            capture.deliver(&buffer, end)
        };
        let first = next();
        thread::sleep(Duration::from_millis(50));
        assert!((0..1099).any(|_| next() == State::Open) || first == State::Open);
        stable_probes(&mut monitor, &voice, Instant::now() - STABLE);

        let run = begin_run(&voice, &link, &mut consumer, &mut next);
        let shown = Instant::now();
        let muted = State::Closed(Reason::Gate(Closed::Muted));
        let mute = |next: &mut dyn FnMut() -> State| {
            switch.schedule_edge(clock(), true);
            assert!((0..8).any(|_| next() == muted));
            assert_eq!(voice.status().mute, Mute::On);
            assert!(voice.is_drained());
        };

        if stop == Stop::MuteDuringShow {
            let mut requests = Vec::new();
            monitor.step(&voice, shown, |request| {
                requests.push(request);
                if request == BLUE {
                    assert!(!voice.is_confirmed());
                    mute(&mut next);
                }
                true
            });
            assert_eq!(requests, [BLUE, Request::Release]);
            assert!(!voice.is_confirmed());
        }
        let mut failed_at = None;
        if stop == Stop::FailedShow {
            transfer(&mut monitor, &voice, shown, BLUE, false);
            failed_at = Some(shown);
        }
        let refresh_pcm = |monitor: &mut Monitor,
                           consumer: &mut Consumer,
                           next: &mut dyn FnMut() -> State,
                           shown: Instant,
                           real_shown: Instant| {
            let mut due = shown + CHECK;
            receive_pcm(
                &voice,
                &link,
                consumer,
                &mut || {
                    let state = next();
                    let at = shown + real_shown.elapsed();
                    if at >= due {
                        transfer(monitor, &voice, at, Request::Refresh, true);
                        due = at + CHECK;
                    }
                    state
                },
                reads,
            );
            due
        };
        if matches!(stop, Stop::MuteWhileStreaming | Stop::FailedRefresh) {
            transfer(&mut monitor, &voice, shown, BLUE, true);
            assert!(voice.is_confirmed());
            let due = refresh_pcm(&mut monitor, &mut consumer, &mut next, shown, shown);
            assert_eq!(next(), State::Open);
            if stop == Stop::FailedRefresh {
                let refresh = due.max(Instant::now());
                transfer(&mut monitor, &voice, refresh, Request::Refresh, false);
                failed_at = Some(refresh);
            } else {
                mute(&mut next);
                transfer(&mut monitor, &voice, Instant::now(), Request::Release, true);
            }
        }

        let signalled = failed_at.is_some();
        let refusal = || {
            if signalled {
                Refused::Signalling
            } else {
                Refused::Muted
            }
        };
        if signalled {
            assert!(!voice.status().ready);
        }
        assert!(voice.is_drained());
        assert_eq!(voice.status().phase, "aborting");
        assert_eq!(voice.confirm(run, shown), Confirmation::Refused);
        assert_eq!(voice.start(1), Err(refusal()));
        assert!(voice.listening().is_none());

        let samples = consumer.samples.len();
        if matches!(stop, Stop::MuteDuringShow | Stop::FailedShow) {
            assert_eq!(samples, 0);
        }
        voice.step(link.id, &mut consumer).unwrap();
        assert_eq!(consumer.requests.len(), 2);
        assert!(consumer.requests[1].is_empty());
        for _ in 0..4 {
            assert_eq!(
                next(),
                if failed_at.is_some() {
                    State::Rearming
                } else {
                    muted
                }
            );
            voice.step(link.id, &mut consumer).unwrap();
            assert_eq!(consumer.samples.len(), samples);
        }
        let end = Message::default().uint(1, RUN_END).into_bytes();
        link.receive(EVENT_RESPONSE, &end).unwrap();
        assert_eq!(voice.status().phase, "idle");
        assert_eq!(voice.start(1), Err(refusal()));
        assert_eq!(voice.status().run, run);
        assert_eq!(consumer.requests.len(), 2);

        let recovered = if let Some(failed) = failed_at {
            monitor.step(&voice, failed + RETRY / 2, |request| {
                panic!("unexpected early {request:?}")
            });
            transfer(
                &mut monitor,
                &voice,
                failed + RETRY,
                Request::Release,
                false,
            );
            transfer(
                &mut monitor,
                &voice,
                failed + RETRY * 2,
                Request::Release,
                true,
            );
            assert_eq!(voice.start(1), Err(Refused::Signalling));
            let recovered = stable_probes(&mut monitor, &voice, failed + RETRY * 2 + CHECK);
            assert!((0..1100).any(|_| next() == State::Open));
            recovered
        } else {
            monitor.step(&voice, Instant::now(), |request| {
                panic!("unexpected {request:?} while muted")
            });
            switch.schedule_edge(clock(), false);
            assert!((0..1100).any(|_| next() == State::Open));
            Instant::now()
        };
        link.receive(PING_RESPONSE, &[]).unwrap();
        assert_eq!(voice.status().run, run);
        voice.step(link.id, &mut consumer).unwrap();
        assert_eq!(consumer.requests.len(), 2);
        assert_eq!(consumer.samples.len(), samples);

        let restarted = begin_run(&voice, &link, &mut consumer, &mut next);
        assert_ne!(restarted, run);
        assert_eq!(voice.confirm(run, Instant::now()), Confirmation::Refused);
        assert_eq!(voice.confirm(restarted, shown), Confirmation::Stale);
        assert!(!voice.is_confirmed());
        let real_shown = Instant::now();
        let shown = real_shown.max(recovered);
        transfer(&mut monitor, &voice, shown, BLUE, true);
        assert!(voice.is_confirmed());
        refresh_pcm(&mut monitor, &mut consumer, &mut next, shown, real_shown);
    });
}
