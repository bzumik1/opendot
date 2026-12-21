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

fn settle(opened: u64, now: u64) {
    thread::sleep(Duration::from_nanos(
        (opened + 50_000_000).saturating_sub(now),
    ));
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
        let mut pull = || {
            let end = read(&mut buffer);
            capture.microphones.lose_frames(PERIOD as u64);
            (capture.deliver(&buffer, end), end.mono_ns)
        };
        let (mut state, mut opened) = pull();
        for _ in 0..1099 {
            if state == State::Open {
                break;
            }
            (state, opened) = pull();
        }
        assert_eq!(state, State::Open);
        stable_probes(&mut monitor, &voice, Instant::now() - STABLE);
        settle(opened, clock());
        let mut next = || pull().0;
        assert_eq!(next(), State::Open);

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

#[test]
#[ignore = "only in an isolated ARM64 snd-aloop guest"]
fn ul9_timed_ring_client() {
    exercise_client(Interruption::DelayedMute);
    exercise_client(Interruption::FailedRefresh);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Interruption {
    DelayedMute,
    FailedRefresh,
}

struct Streamed {
    peer: thread::JoinHandle<(crate::api::tests::NoiseClient, Vec<Vec<u8>>)>,
    before: u64,
    after: u64,
    blue_dropped: u64,
    raw: Vec<u8>,
    ends: Vec<u64>,
    safe_periods: usize,
    refreshes: usize,
    frozen: Option<u32>,
}

fn service(monitor: &mut Monitor, voice: &Voice, succeed: bool) -> Vec<Request> {
    let mut requests = Vec::new();
    monitor.step(voice, Instant::now(), |request| {
        requests.push(request);
        succeed
    });
    requests
}

fn exercise_client(stop: Interruption) {
    const PERIOD: usize = voice_input::alsa::PERIOD;
    const BYTES: usize = PERIOD * voice_input::FRAME_BYTES;
    const LATENCY_NS: u64 = 250_000_000;
    const PRESS: usize = 40;
    const MIN_SENT: u32 = 10;
    const EXTRA: usize = 4;
    const LIMIT: usize = 200;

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
    let mut config = noise_config();
    config.voice = Some(voice.clone());
    let mut client = connect(start(config));
    subscribe_client(&mut client, 4);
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

    let source = ul9::source();
    let mut monitor = Monitor::default();
    let streamed = timed_stream(&source, |read| {
        let mut buffer = vec![0; BYTES];
        let mut pull = |capture: &mut Capture, buffer: &mut [u8]| {
            let end = read(buffer);
            capture.microphones.lose_frames(PERIOD as u64);
            let poll = clock();
            (capture.deliver(buffer, end), poll, end)
        };
        let mut opened = 0;
        assert!((0..1100).any(|_| {
            let (state, _, end) = pull(&mut capture, &mut buffer);
            opened = end.mono_ns;
            state == State::Open
        }));
        assert_eq!(capture.input.state(), State::Open);
        stable_probes(&mut monitor, &voice, Instant::now() - STABLE);
        settle(opened, clock());
        assert_eq!(pull(&mut capture, &mut buffer).0, State::Open);

        voice.start(MAX_FRAMES).unwrap();
        let accepted = thread::spawn(move || {
            accept(&mut client);
            client
        });
        let run = voice.status().run;
        for _ in 0..7 {
            assert_eq!(pull(&mut capture, &mut buffer).0, State::Open);
            assert_eq!(voice.status().sent, 0);
            assert!(!voice.is_confirmed());
        }
        let client = accepted.join().unwrap();
        wait_phase(&voice, "streaming");
        assert_eq!(voice.status().capture, Captures::Running);
        let peer = aborted_client(client);

        let before = (capture.clock)();
        let shown = service(&mut monitor, &voice, true);
        let after = (capture.clock)();
        assert_eq!(shown, [BLUE]);
        assert!(Duration::from_nanos(after - before) < crate::ring_monitor::MAX_TRANSFER);
        assert!(voice.is_confirmed());
        assert_eq!(voice.status().run, run);
        let blue_dropped = capture.tap.dropped();

        let mut raw = Vec::new();
        let mut ends = Vec::new();
        let mut latest = Vec::new();
        let mut refreshes = 0;
        let mut press: Option<u64> = None;
        let mut safe_periods = 0;
        let mut frozen = None;
        let mut tail = 0;
        let mut n = 0;
        while tail <= EXTRA {
            n += 1;
            assert!(n <= LIMIT, "no interruption within {LIMIT} periods");
            if n == PRESS + 12
                && let Some(at) = press
            {
                let until = at + LATENCY_NS + 5_000_000;
                thread::sleep(Duration::from_nanos(until.saturating_sub(clock())));
            }
            let (state, poll, end) = pull(&mut capture, &mut buffer);
            if let Some(sent) = frozen {
                assert_eq!(state, State::Rearming);
                assert_eq!(voice.status().sent, sent);
                tail += 1;
                continue;
            }
            if state != State::Open {
                assert_eq!(stop, Interruption::DelayedMute);
                assert_eq!(state, State::Closed(Reason::Gate(Closed::Muted)));
                assert_eq!(voice.status().mute, Mute::On);
                let requests = service(&mut monitor, &voice, true);
                if tail == 0 {
                    assert!(clock() >= press.unwrap() + LATENCY_NS);
                    assert_eq!(requests, [Request::Release]);
                    assert!(matches!(voice.status().phase, "aborting" | "draining"));
                    assert!(voice.is_drained());
                } else {
                    assert!(requests.is_empty());
                }
                tail += 1;
                continue;
            }
            if let Some(at) = press {
                assert!(poll < at + LATENCY_NS);
            }
            raw.extend_from_slice(&buffer);
            ends.push(end.mono_ns - end.uncertainty_ns);
            latest.push(end.mono_ns + end.uncertainty_ns);
            assert_eq!(voice.status().phase, "streaming");
            assert!(voice.is_confirmed());
            if stop == Interruption::DelayedMute && n == PRESS {
                let at = clock();
                switch.schedule_edge(at + LATENCY_NS, true);
                press = Some(at);
                safe_periods = latest.iter().take_while(|&&t| t <= at).count();
                assert!(voice.status().sent >= MIN_SENT);
                assert_eq!(capture.tap.dropped(), blue_dropped);
            }
            let failing = stop == Interruption::FailedRefresh
                && refreshes >= 2
                && voice.status().sent >= MIN_SENT;
            if failing {
                assert_eq!(capture.tap.dropped(), blue_dropped);
            }
            let requests = service(&mut monitor, &voice, !failing);
            match requests.as_slice() {
                [] => {}
                [Request::Refresh] if failing => {
                    frozen = Some(voice.status().sent);
                    safe_periods = ends.len();
                    assert!(!voice.status().ready);
                    assert!(voice.is_drained());
                    assert!(matches!(voice.status().phase, "aborting" | "draining"));
                    assert_eq!(voice.confirm(run, Instant::now()), Confirmation::Refused);
                    assert_eq!(voice.start(1), Err(Refused::Signalling));
                    assert!(voice.listening().is_none());
                    tail += 1;
                }
                [Request::Refresh] => refreshes += 1,
                _ => panic!("unexpected {requests:?}"),
            }
        }
        Streamed {
            peer,
            before,
            after,
            blue_dropped,
            raw,
            ends,
            safe_periods,
            refreshes,
            frozen,
        }
    });

    let Streamed {
        peer,
        before,
        after,
        blue_dropped,
        raw,
        ends,
        safe_periods,
        refreshes,
        frozen,
    } = streamed;
    let (mut client, frames) = peer.join().unwrap();
    let received = frames.len();
    assert!(received > 0);
    assert_eq!(received, voice.status().sent as usize);
    match stop {
        Interruption::DelayedMute => assert_eq!(frozen, None),
        Interruption::FailedRefresh => {
            assert_eq!(frozen.map(|sent| sent as usize), Some(received));
            assert_eq!(safe_periods, ends.len());
        }
    }
    assert!(refreshes >= 2);
    assert!(safe_periods > 0 && safe_periods <= ends.len());
    let dropped = (capture.tap.dropped() - blue_dropped) as usize;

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
    let reachable = restart_offsets(
        &ends,
        0,
        (before, after),
        PERIOD / ul9::FACTOR,
        capture.input.reference_offset(),
        |since| capture.tap.skipped_samples_since(since),
    );

    let safe = ul9::decimated(&raw[..safe_periods * BYTES], 0);
    let pcm: Vec<i16> = frames.iter().flat_map(|frame| decoded(frame)).collect();
    let found: Vec<usize> = reachable
        .iter()
        .flat_map(|range| range.clone())
        .filter(|&at| safe.get(at..at + pcm.len()) == Some(pcm.as_slice()))
        .collect();
    let [offset] = found[..] else {
        panic!(
            "received PCM matches at {found:?} within {reachable:?}, safe through {} samples",
            safe.len()
        );
    };

    let reference = ul9::decimated(&raw, 0);
    let held = received * FRAME_SAMPLES + dropped + capture.input.reference_offset();
    assert!(
        reference.len() >= held,
        "reference {} samples, held {held} (received={received} dropped={dropped})",
        reference.len()
    );
    assert_eq!(
        reference.len() - held,
        offset,
        "held accounting disagrees with the located PCM (received={received} dropped={dropped})"
    );
    let queued_end = offset + received * FRAME_SAMPLES + dropped;
    assert!(
        queued_end <= safe.len(),
        "queue ends at {queued_end}, safe through {} samples",
        safe.len()
    );
    let expected = ul9::frames(&safe[offset..]);
    assert!(expected.len() >= received);
    assert!(
        frames.iter().eq(&expected[..received]),
        "wrong audio at offset {offset}"
    );

    expect_silence(&mut client);
    end_run(&mut client);
    wait_phase(&voice, "idle");
    match stop {
        Interruption::DelayedMute => {
            assert_eq!(voice.start(1), Err(Refused::Muted));
            assert!(capture.tap.start(1).is_none());
        }
        Interruption::FailedRefresh => assert_eq!(voice.start(1), Err(Refused::Signalling)),
    }
    println!(
        "UL9 timed ring client verified stop={stop:?} received={received} offset={offset} dropped={dropped} refreshes={refreshes} safe_periods={safe_periods} open_periods={}",
        ends.len()
    );
}
