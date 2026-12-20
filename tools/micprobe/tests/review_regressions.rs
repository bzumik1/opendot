mod common;

use common::{AGE_DRIFT, ROUNDING, anchor_after, at, chunks, open_at, step};
use micprobe::dropout::{SlotEvent, ZeroKind};
use micprobe::frame::{Capture, FULL_SCALE, Layout, Sku};
use micprobe::ident::Verdict;
use micprobe::mute::{Closed, Event, Gate, MuteReading, Policy};
use micprobe::report::{Analysis, Options, RefProof, analyze};
use micprobe::split::Pipeline;
use micprobe::sync::estimate_lag;
use micprobe::synth::{Rng, Scene, render};

fn tlv() -> Layout {
    Layout::ul9(Sku::Tlv320adc5140)
}

fn run(cap: &Capture, mute: MuteReading) -> Analysis {
    analyze(
        cap,
        &tlv(),
        &Options {
            mute,
            expected_frames: None,
            trailing_bytes: 0,
        },
    )
}

fn assert_no_false_sync(a: &Analysis, pairs_must_be_unconfident: bool) {
    let all = a
        .echo
        .iter()
        .flat_map(|m| [m.voice, m.full_rate])
        .chain(a.pairs.iter().map(|(_, _, e)| *e))
        .flatten();
    for e in all {
        assert!(e.psr.is_finite(), "{e:?}");
    }
    if pairs_must_be_unconfident {
        for (_, _, e) in &a.pairs {
            assert!(e.is_none_or(|e| !e.confident()), "{e:?}");
        }
    }
}

#[test]
fn p1_stale_gap_resets_the_hold_and_releases_nothing_from_before() {
    let p = Policy::synthetic(96_000);
    let cap = render(&Scene::playback(Sku::Tlv320adc5140, 2.0)).capture;
    let mut g = Gate::new(p, tlv().mics());
    let mut out = Vec::new();
    for (k, mut c) in chunks(&cap, 960).into_iter().enumerate() {
        let read = !(48_000..96_000).contains(&(k * 960));
        step(&mut g, read.then_some(MuteReading::Unmuted), &mut c);
        out.extend_from_slice(&c[0]);
    }
    let opened: Vec<u64> = g
        .events()
        .iter()
        .filter_map(|e| match e {
            Event::Opened { frame } => Some(*frame),
            _ => None,
        })
        .collect();
    assert_eq!(
        opened,
        vec![
            (p.open_hold + ROUNDING) as u64,
            (96_000 + p.open_hold + ROUNDING) as u64
        ]
    );
    let first = (96_000..out.len()).find(|&i| out[i] != 0).unwrap();
    assert_eq!(first, 96_000 + p.open_hold + ROUNDING + p.retention());
    assert_eq!(out[first], cap.channels[0][96_000 + p.open_hold + ROUNDING]);
}

fn leak_run(
    p: Policy,
    poll: usize,
    latency: usize,
    toggles: &[usize],
    frames: usize,
) -> (usize, usize, usize) {
    let truth = |i: usize| toggles.iter().filter(|&&t| t <= i).count() % 2 == 1;
    let mut g = Gate::new(p, vec![0]);
    let mut leaked = 0;
    let mut released = 0;
    for i in 0..frames {
        let reading = (i % poll == 0).then(|| {
            if i.checked_sub(latency).is_some_and(truth) {
                MuteReading::Muted
            } else {
                MuteReading::Unmuted
            }
        });
        let mut one = vec![vec![i as i32 + 1]];
        step(&mut g, reading, &mut one);
        if one[0][0] != 0 {
            released += 1;
            let src = one[0][0] as usize - 1;
            if truth(src) {
                leaked += 1;
            }
        }
    }
    let caught_open = toggles
        .iter()
        .step_by(2)
        .filter(|&&press| press < frames && open_at(g.events(), press as u64))
        .count();
    (leaked, released, caught_open)
}

#[test]
fn p1_retention_covers_reading_age_and_switch_latency() {
    let p = Policy::synthetic(96_000);
    assert_eq!(
        p.retention(),
        (p.max_reading_age + p.switch_latency().unwrap()).next_multiple_of(6)
    );
    let (leaked, _, caught_open) = leak_run(p, 18_240, 0, &[182_401], 3 * 96_000);
    assert_eq!((leaked, caught_open), (0, 0));
    let worst_poll = p.max_reading_age - AGE_DRIFT - 2 * ROUNDING;
    let (leaked, released, caught_open) = leak_run(
        p,
        worst_poll,
        p.switch_latency().unwrap(),
        &[96_000 + 1, 150_000, 240_000 + 3],
        4 * 96_000,
    );
    assert_eq!((leaked, caught_open), (0, 2));
    assert!(released > 0);
}

#[test]
fn p1_random_polls_and_latencies_within_the_assumption_never_leak() {
    let p = Policy::synthetic(96_000);
    let mut rng = Rng::new(2024);
    let mut presses_while_open = 0;
    for _ in 0..24 {
        let poll = 1 + ((rng.uniform() + 1.0) / 2.0 * (p.max_reading_age - 1) as f64) as usize;
        let latency = ((rng.uniform() + 1.0) / 2.0 * p.switch_latency().unwrap() as f64) as usize;
        let mut toggles = Vec::new();
        let mut t = 0usize;
        while t < 4 * 96_000 {
            let shortest = if toggles.len() % 2 == 1 {
                poll + 1
            } else {
                2_000
            };
            t += shortest + ((rng.uniform() + 1.0) * 40_000.0) as usize;
            toggles.push(t);
        }
        let (leaked, _, caught_open) = leak_run(p, poll, latency, &toggles, 4 * 96_000);
        assert_eq!(leaked, 0, "poll {poll} latency {latency}");
        presses_while_open += caught_open;
    }
    assert!(presses_while_open >= 30, "{presses_while_open}");
}

#[test]
fn p1_latency_beyond_the_assumption_is_outside_the_guarantee() {
    let p = Policy::synthetic(96_000);
    let (leaked, _, caught_open) = leak_run(
        p,
        p.max_reading_age - AGE_DRIFT - 2 * ROUNDING,
        p.switch_latency().unwrap() + 9_600,
        &[150_001],
        3 * 96_000,
    );
    assert_eq!(caught_open, 1);
    assert!(leaked > 0);
}

fn marks(frames: usize) -> Capture {
    let mut cap = render(&Scene::idle(Sku::Tlv320adc5140, frames as f64 / 96_000.0)).capture;
    for (k, ch) in cap.channels.iter_mut().take(3).enumerate() {
        for (i, v) in ch.iter_mut().enumerate() {
            *v = ((i as i32 + 1) << 2) | k as i32;
        }
    }
    cap
}

fn unmark(v: f32) -> Option<usize> {
    let x = (f64::from(v) * FULL_SCALE).round() as i64;
    (x != 0).then(|| (x >> 2) as usize - 1)
}

#[test]
fn p1_pipeline_discards_both_branches_on_close_and_never_leaks() {
    let p = Policy::synthetic(96_000);
    let frames = 4 * 96_000;
    let cap = marks(frames);
    let toggles = [120_000usize, 180_000, 300_000];
    let truth = |i: usize| toggles.iter().filter(|&&t| t <= i).count() % 2 == 1;
    let mut pipe = Pipeline::new(&tlv(), p, true).unwrap();
    let mut released = 0;
    let mut discarded_after_close = 0;
    for (k, block) in chunks(&cap, 960).into_iter().enumerate() {
        let f = k * 960;
        let closures_before = pipe.gate().closures();
        pipe.anchor(anchor_after(f as u64, block[0].len()));
        if !(240_000..260_000).contains(&f) {
            let reading = if truth(f) {
                MuteReading::Muted
            } else {
                MuteReading::Unmuted
            };
            pipe.observe(at(f, reading));
        }
        let out = pipe.process(&block);
        let closed_here = pipe.gate().closures() != closures_before;
        for w in &out.wideband {
            for (i, &v) in w.iter().enumerate() {
                if let Some(src) = unmark(v) {
                    released += 1;
                    assert!(!truth(src), "wideband released {src} captured while muted");
                    assert_eq!(f + i - src, p.retention());
                }
            }
        }
        if closed_here {
            discarded_after_close += 1;
            assert!(out.wideband.iter().flatten().all(|&v| v == 0.0));
            assert!(out.voice_mics.iter().flatten().all(|&v| v == 0.0));
        }
    }
    assert!(released > 0);
    assert!(discarded_after_close >= 3);
    let reasons: Vec<Closed> = pipe
        .gate()
        .events()
        .iter()
        .filter_map(|e| match e {
            Event::Closed { reason, .. } => Some(*reason),
            _ => None,
        })
        .collect();
    assert!(reasons.contains(&Closed::Muted));
    assert!(reasons.contains(&Closed::Stale));
}

#[test]
fn p1_fault_closes_retracts_and_needs_a_fresh_reading_and_hold() {
    let p = Policy::synthetic(96_000);
    let cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.5)).capture;
    let mut pipe = Pipeline::new(&tlv(), p, true).unwrap();
    let mut voice_nonzero_after = 0;
    for (k, block) in chunks(&cap, 960).into_iter().enumerate() {
        if k == 62 {
            pipe.fault();
        }
        pipe.anchor(anchor_after(k as u64 * 960, block[0].len()));
        if k != 62 {
            pipe.observe(at(k * 960, MuteReading::Unmuted));
        }
        let out = pipe.process(&block);
        let f = k * 960;
        if (62 * 960..=62 * 960 + p.open_hold + p.retention()).contains(&f) {
            assert!(
                out.wideband.iter().flatten().all(|&v| v == 0.0),
                "block {k}"
            );
        }
        if f > 63 * 960 + p.open_hold + p.retention() {
            voice_nonzero_after += out.voice_mics[0].iter().filter(|&&v| v != 0.0).count();
        }
    }
    assert!(pipe.gate().events().iter().any(|e| matches!(
        e,
        Event::Closed {
            reason: Closed::Fault,
            frame: 59_520,
            ..
        }
    )));
    assert!(pipe.gate().events().contains(&Event::Opened {
        frame: (63 * 960 + p.open_hold + ROUNDING) as u64
    }));
    assert!(voice_nonzero_after > 0);
}

#[test]
fn p2_short_inputs_never_confirm_sync_or_mapping() {
    let full = render(&Scene::playback(Sku::Tlv320adc5140, 0.1)).capture;
    for n in [2usize, 3, 10, 100, 200, 960, 4_800] {
        let a = run(&full.slice(0, n), MuteReading::Unmuted);
        assert_ne!(a.verdict, Verdict::Consistent, "n={n}");
        assert!(matches!(a.proof, RefProof::Unproven(_)), "n={n}");
        assert!(a.echo.iter().all(|m| m.voice.is_none()), "n={n}");
        assert_no_false_sync(&a, n < micprobe::sync::MIN_OVERLAP);
    }
    let mut rng = Rng::new(7);
    for n in [3usize, 5, 8, 20, 200, 1_000] {
        let x: Vec<f64> = (0..n).map(|_| rng.gauss()).collect();
        let y: Vec<f64> = (0..n).map(|_| rng.gauss()).collect();
        for (lo, hi) in [(0, 320), (-16, 16)] {
            if let Some(e) = estimate_lag(&x, &y, lo, hi) {
                assert!(e.psr.is_finite(), "n={n} {e:?}");
                assert!(!e.confident(), "n={n} {e:?}");
            }
        }
    }
}

#[test]
fn p2_a_lag_with_no_sidelobes_is_never_confident() {
    let mut rng = Rng::new(1);
    let x: Vec<f64> = (0..20_000).map(|_| rng.gauss()).collect();
    let e = estimate_lag(&x, &x, 0, 2).unwrap();
    assert_eq!(e.lag, 0);
    assert!(e.psr.is_finite());
    assert!(!e.confident());
}

#[test]
fn p2_independent_noise_reference_never_confirms() {
    for secs in [0.01f64, 0.05, 0.2, 1.0] {
        for seed in 1..=8u64 {
            let mut s = Scene::idle(Sku::Tlv320adc5140, secs);
            s.seed = seed;
            let mut cap = render(&s).capture;
            let mut rng = Rng::new(seed * 7919);
            for v in cap.channels[4].iter_mut() {
                *v = (rng.gauss() * 0.01 * FULL_SCALE) as i32;
            }
            let a = run(&cap, MuteReading::Unknown);
            assert!(
                a.echo.iter().all(|m| m.voice.is_none()),
                "secs {secs} seed {seed}"
            );
            assert!(matches!(a.proof, RefProof::Unproven(_)));
            assert_ne!(a.verdict, Verdict::Consistent);
            assert_no_false_sync(&a, false);
        }
    }
}

#[test]
fn p2_short_playback_gives_no_wrong_confident_lag() {
    for frames in [100usize, 200, 480, 960, 1_920, 4_800, 9_600] {
        for seed in 1..=10u64 {
            let mut s = Scene::playback(Sku::Tlv320adc5140, 0.1);
            s.seed = seed;
            let a = run(&render(&s).capture.slice(0, frames), MuteReading::Unknown);
            for m in &a.echo {
                if let Some(e) = m.voice {
                    let truth = s.echo_lag[m.mic] as i64;
                    assert!(
                        (e.lag * 6 - truth).abs() <= 3,
                        "frames {frames} seed {seed} {e:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn p2_reference_that_is_not_dl2_is_not_consistent() {
    let mut copy = render(&Scene::idle(Sku::Tlv320adc5140, 1.0)).capture;
    copy.channels[4] = copy.channels[0].clone();
    copy.channels[5] = copy.channels[1].clone();
    let a = run(&copy, MuteReading::Unmuted);
    assert_eq!(a.verdict, Verdict::Unverifiable);
    assert!(
        matches!(&a.proof, RefProof::Unproven(w) if w.contains("copy") || w.contains("no confident")),
        "{:?}",
        a.proof
    );

    let mut delayed = render(&Scene::idle(Sku::Tlv320adc5140, 1.0)).capture;
    let src = delayed.channels[0].clone();
    for (i, v) in delayed.channels[4].iter_mut().enumerate() {
        *v = if i >= 1 { src[i - 1] } else { 0 };
    }
    let a = run(&delayed, MuteReading::Unmuted);
    assert_eq!(a.verdict, Verdict::Unverifiable, "{:?}", a.proof);

    let mut impulse = render(&Scene::idle(Sku::Tlv320adc5140, 1.0)).capture;
    impulse.channels[4][0] = 1;
    let a = run(&impulse, MuteReading::Unmuted);
    assert_eq!(a.verdict, Verdict::Unverifiable);

    let a = run(
        &render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture,
        MuteReading::Unmuted,
    );
    assert_eq!(a.ident.converter, Verdict::Consistent);
    assert_eq!(a.verdict, Verdict::Unverifiable);
    assert_eq!(a.proof, RefProof::EchoCompatible { channel: 4 });
}

#[test]
fn p2_mic_order_is_reported_as_an_assumption_not_verified() {
    let mut cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    cap.channels.swap(0, 2);
    let a = run(&cap, MuteReading::Unmuted);
    let text = a.to_string();
    assert!(text.contains("mic_order=assumed"), "{text}");
    assert!(!text.contains("mic_order=verified"));
}

#[test]
fn p2_all_converter_zero_with_silent_reference_is_not_called_a_dropout() {
    let s = Scene::by_name("mute-cut", Sku::Tlv320adc5140, 1.5).unwrap();
    for mute in [MuteReading::Muted, MuteReading::Unmuted] {
        let a = run(&render(&s).capture, mute);
        assert!(a.continuity.dropouts().is_empty());
        assert_eq!(a.continuity.zero_runs[0].kind, ZeroKind::MicsSilent);
        assert!(a.continuity.slot_events.is_empty());
    }
    let mut cap = render(&Scene::idle(Sku::Tlv320adc5140, 1.5)).capture;
    for ch in cap.channels.iter_mut().take(4) {
        ch[48_000..96_000].iter_mut().for_each(|v| *v = 0);
    }
    let a = run(&cap, MuteReading::Muted);
    assert!(a.continuity.dropouts().is_empty());
    assert_eq!(a.continuity.zero_runs.len(), 1);
    assert_eq!(
        a.continuity.zero_runs[0].kind,
        ZeroKind::AllSilentNothingPlaying
    );
}

#[test]
fn p2_swapped_microphones_keep_the_slot_verdict_and_leave_the_order_assumed() {
    let mut cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    cap.channels.swap(0, 2);
    let a = run(&cap, MuteReading::Unmuted);
    assert_eq!(a.ident.verdict, Verdict::Unverifiable);
    assert_eq!(a.ident.converter, Verdict::Consistent);
    assert_eq!(a.verdict, Verdict::Unverifiable);
    assert_eq!(a.proof, RefProof::EchoCompatible { channel: 4 });
    assert!(a.to_string().contains("mic_order=assumed"));
    assert_eq!(a.continuity.slot_shifts(), 0);
}

#[test]
fn p3_dead_microphone_is_not_a_slot_shift() {
    let mut d = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    d.channels[1].iter_mut().for_each(|v| *v = 0);
    let a = run(&d, MuteReading::Unmuted);
    assert_eq!(a.continuity.slot_shifts(), 0);
    assert_eq!(
        a.continuity.slot_events,
        vec![SlotEvent::Silent { frame: 0, slot: 1 }]
    );
    assert_eq!(a.verdict, Verdict::Mismatch);
}

#[test]
fn p3_truncated_input_closes_and_is_signalled() {
    let cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    let a = analyze(
        &cap,
        &tlv(),
        &Options {
            mute: MuteReading::Unmuted,
            expected_frames: None,
            trailing_bytes: 5,
        },
    );
    assert!(a.truncated);
    assert_eq!(a.gate.final_state, "closed:fault");
    assert!(a.gate.events.iter().any(|e| matches!(
        e,
        Event::Closed {
            reason: Closed::Fault,
            ..
        }
    )));
    assert!(
        a.to_string()
            .contains("input=truncated trailing_bytes=5 gate=forced-closed")
    );
}

#[test]
fn p3_gate_is_independent_of_block_size() {
    let cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    let p = Policy::synthetic(96_000);
    let run = |size: usize| {
        let mut g = Gate::new(p, tlv().mics());
        let mut out = Vec::new();
        let mut f = 0;
        for mut c in chunks(&cap, size) {
            let reading = (f % 960 == 0).then_some(if (40_000..60_000).contains(&f) {
                MuteReading::Muted
            } else {
                MuteReading::Unmuted
            });
            let len = c[0].len();
            step(&mut g, reading, &mut c);
            out.extend(c[0].clone());
            f += len;
        }
        (out, g.events().to_vec())
    };
    assert_eq!(run(960), run(1));
    assert_eq!(run(960), run(480));
}

#[test]
fn p3_mute_transitions_and_read_outage_end_to_end() {
    let p = Policy::synthetic(96_000);
    let cap = render(&Scene::playback(Sku::Tlv320adc5140, 3.0)).capture;
    let plan = |f: usize| -> Option<MuteReading> {
        match f {
            0..60_000 => Some(MuteReading::Unmuted),
            60_000..100_000 => Some(MuteReading::Muted),
            100_000..140_000 => Some(MuteReading::Unknown),
            140_000..200_000 => Some(MuteReading::Unmuted),
            200_000..230_000 => None,
            _ => Some(MuteReading::Unmuted),
        }
    };
    let mut g = Gate::new(p, tlv().mics());
    for (k, mut c) in chunks(&cap, 960).into_iter().enumerate() {
        step(&mut g, plan(k * 960), &mut c);
    }
    let ev: Vec<Event> = g
        .events()
        .iter()
        .copied()
        .filter(|e| matches!(e, Event::Opened { .. } | Event::Closed { .. }))
        .collect();
    let stale_at = 199_680 + p.max_reading_age - AGE_DRIFT;
    assert_eq!(
        ev,
        vec![
            Event::Opened {
                frame: (p.open_hold + ROUNDING) as u64
            },
            Event::Closed {
                frame: 60_480,
                reason: Closed::Muted,
                retracted: p.retention()
            },
            Event::Opened {
                frame: (140_160 + p.open_hold + ROUNDING) as u64
            },
            Event::Closed {
                frame: stale_at as u64,
                reason: Closed::Stale,
                retracted: (stale_at - 140_160 - p.open_hold - ROUNDING).min(p.retention())
            },
            Event::Opened {
                frame: (230_400 + p.open_hold + ROUNDING) as u64
            },
        ]
    );
}
