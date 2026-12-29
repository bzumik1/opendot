mod common;

use common::{ROUNDING, chunks, step};
use micprobe::frame::{Layout, Sku};
use micprobe::mute::{Closed, Event, Gate, MuteReading, Policy, SW_MUTE_DEVICE};
use micprobe::mute_sensor::bit;
use micprobe::synth::{Rng, Scene, render};
use std::num::NonZeroUsize;

fn policy() -> Policy {
    Policy::synthetic(96_000)
}

fn gate() -> Gate {
    Gate::new(policy(), Layout::ul9(Sku::Tlv320adc5140).mics())
}

fn speech(seconds: f64) -> micprobe::frame::Capture {
    render(&Scene::playback(Sku::Tlv320adc5140, seconds)).capture
}

fn mic_output(block: &[Vec<i32>]) -> Vec<i32> {
    block[0..3].iter().flatten().copied().collect()
}

#[test]
fn a_missing_switch_byte_is_not_a_state() {
    let mut bits = [0u8; 2];
    assert_eq!(bit(&[], SW_MUTE_DEVICE), None);
    assert_eq!(bit(&[0xff], SW_MUTE_DEVICE), None);
    assert_eq!(bit(&bits, SW_MUTE_DEVICE), Some(false));
    bits[SW_MUTE_DEVICE / 8] |= 1 << (SW_MUTE_DEVICE % 8);
    assert_eq!(bit(&bits, SW_MUTE_DEVICE), Some(true));
    assert_eq!(bit(&[0xff, 0xbf], SW_MUTE_DEVICE), Some(false));
}

#[test]
fn no_reading_and_unknown_keep_the_gate_closed() {
    let cap = speech(1.0);
    let mut g = gate();
    let mut a = cap.channels.clone();
    g.process(&mut a);
    assert!(mic_output(&a).iter().all(|&v| v == 0));
    assert_eq!(g.state(), Err(Closed::NoReading));
    let mut g = gate();
    for mut c in chunks(&cap, 960) {
        step(&mut g, Some(MuteReading::Unknown), &mut c);
        assert!(mic_output(&c).iter().all(|&v| v == 0));
    }
    assert_eq!(g.state(), Err(Closed::Unknown));
    assert_eq!(g.open_frames(), 0);
}

#[test]
fn references_are_never_touched() {
    let cap = speech(0.3);
    let mut g = gate();
    let mut a = cap.channels.clone();
    g.process(&mut a);
    assert_eq!(a[4], cap.channels[4]);
    assert_eq!(a[5], cap.channels[5]);
}

#[test]
fn unmuted_opens_after_the_hold_and_output_is_delayed_by_the_retract() {
    let p = policy();
    let cap = speech(1.0);
    let mut g = gate();
    let mut out = vec![Vec::new(); 6];
    for mut c in chunks(&cap, 960) {
        step(&mut g, Some(MuteReading::Unmuted), &mut c);
        for (o, x) in out.iter_mut().zip(c) {
            o.extend(x);
        }
    }
    assert_eq!(
        g.events()[0],
        Event::Opened {
            frame: (p.open_hold + ROUNDING) as u64
        }
    );
    let first_open = p.open_hold + ROUNDING;
    assert!(out[0][..first_open + p.retention()].iter().all(|&v| v == 0));
    assert_eq!(
        out[0][first_open + p.retention()..],
        cap.channels[0][first_open..cap.frames() - p.retention()]
    );
}

#[test]
fn mute_closes_at_once_and_retracts_what_was_in_flight() {
    let p = policy();
    let cap = speech(1.5);
    let mute_at = 96_000;
    let mut g = gate();
    let mut out = vec![Vec::new(); 6];
    for (k, mut c) in chunks(&cap, 960).into_iter().enumerate() {
        let reading = if k * 960 < mute_at {
            MuteReading::Unmuted
        } else {
            MuteReading::Muted
        };
        step(&mut g, Some(reading), &mut c);
        for (o, x) in out.iter_mut().zip(c) {
            o.extend(x);
        }
    }
    assert!(g.events().contains(&Event::Closed {
        frame: mute_at as u64,
        reason: Closed::Muted,
        retracted: p.retention()
    }));
    assert!(out[0][mute_at..].iter().all(|&v| v == 0));
    let last_released = mute_at - p.retention();
    assert_eq!(out[0][mute_at - 1], cap.channels[0][last_released - 1]);
    assert!(
        g.events()
            .iter()
            .any(|e| matches!(e, Event::NonZeroWhileMuted { .. }))
    );
}

#[test]
fn stale_reading_closes_the_gate() {
    let p = policy();
    let cap = speech(1.5);
    let mut g = gate();
    let mut a = cap.channels.clone();
    step(&mut g, Some(MuteReading::Unmuted), &mut a);
    assert_eq!(g.state(), Err(Closed::Stale));
    let stale_at = (p.max_reading_age + 1) as u64;
    assert!(a[0][stale_at as usize..].iter().all(|&v| v == 0));
    assert_eq!(g.open_frames(), 0);
}

#[test]
fn digital_zero_while_unmuted_is_a_suspected_cut_and_needs_a_new_hold() {
    let p = policy();
    let mut s = Scene::idle(Sku::Tlv320adc5140, 2.0);
    s.mute_cut = Some((60_000, 120_000));
    let cap = render(&s).capture;
    let mut g = gate();
    for mut c in chunks(&cap, 960) {
        step(&mut g, Some(MuteReading::Unmuted), &mut c);
    }
    let ev = g.events();
    let suspect = (60_000 + p.suspect_zero_run - 1) as u64;
    assert!(ev.contains(&Event::SuspectCut { frame: suspect }), "{ev:?}");
    assert!(ev.contains(&Event::Closed {
        frame: suspect,
        reason: Closed::SuspectCut,
        retracted: p.retention()
    }));
    let mut reopened = ev.iter().filter_map(|e| match e {
        Event::Opened { frame } => Some(*frame),
        _ => None,
    });
    assert_eq!(
        reopened.next_back(),
        Some((120_000 + p.open_hold - 1) as u64)
    );
}

#[test]
fn random_readings_never_release_audio_captured_while_not_safely_open() {
    let p = policy();
    let frames = 96_000 * 6;
    let mut rng = Rng::new(99);
    let mut g = Gate::new(p, vec![0]);
    let mut open = Vec::with_capacity(frames);
    let mut unmuted = Vec::with_capacity(frames);
    let mut reading = MuteReading::Unknown;
    let mut released = Vec::new();
    let mut f = 0;
    while f < frames {
        let n = (((rng.uniform() + 1.0) * 6000.0) as usize + 1).min(frames - f);
        let r = match ((rng.uniform() + 1.0) * 8.0) as u32 {
            0 => MuteReading::Muted,
            1 => MuteReading::Unknown,
            _ => MuteReading::Unmuted,
        };
        let refresh = rng.uniform() > -0.9;
        for i in f..f + n {
            let read = refresh && (i - f) % 4800 == 0;
            if read {
                reading = r;
            }
            let mut one = vec![vec![i as i32 + 1]];
            step(&mut g, read.then_some(r), &mut one);
            open.push(g.is_open());
            unmuted.push(reading == MuteReading::Unmuted);
            if one[0][0] != 0 {
                released.push((i, one[0][0] as usize - 1));
            }
        }
        f += n;
    }
    assert!(released.len() > 1_000, "{}", released.len());
    assert!(released.len() < frames / 2, "{}", released.len());
    for &(out, src) in &released {
        assert_eq!(out - src, p.retention());
        assert!(
            open[src..=out].iter().all(|&o| o),
            "released {src} across a closed gate"
        );
        assert!(
            unmuted[src..=out].iter().all(|&u| u),
            "released {src} across a non-unmuted reading"
        );
    }
}

fn cycles(g: &mut Gate, count: usize) {
    let block = 960;
    let live: Vec<Vec<i32>> = (0..6)
        .map(|c| (0..block).map(|i| ((i * 7 + c) % 251) as i32 + 1).collect())
        .collect();
    let silent = vec![vec![0; block]; 6];
    for cycle in 0..count {
        for _ in 0..30 {
            let mut b = live.clone();
            step(g, Some(MuteReading::Unmuted), &mut b);
        }
        if cycle % 3 == 0 {
            for _ in 0..8 {
                let mut b = silent.clone();
                step(g, Some(MuteReading::Unmuted), &mut b);
            }
        }
        for _ in 0..2 {
            let mut b = live.clone();
            step(g, Some(MuteReading::Muted), &mut b);
        }
    }
}

#[test]
fn the_event_history_is_complete_unless_a_limit_is_set() {
    let mut g = gate();
    cycles(&mut g, 90);
    assert_eq!(g.events_dropped(), 0);
    let opened = g
        .events()
        .iter()
        .filter(|e| matches!(e, Event::Opened { .. }))
        .count();
    assert!(opened >= 90, "{opened}");
    assert!(
        g.events()
            .iter()
            .any(|e| matches!(e, Event::SuspectCut { .. }))
    );
    assert!(g.events().len() > 200, "{}", g.events().len());
}

#[test]
fn a_limit_keeps_the_newest_events_and_changes_no_decision() {
    let limit = NonZeroUsize::new(16).unwrap();
    let mut full = gate();
    let mut bounded = gate();
    bounded.limit_events(limit);
    for round in 0..4 {
        cycles(&mut full, 25);
        cycles(&mut bounded, 25);
        assert!(bounded.events().len() <= limit.get());
        let all = full.events();
        let kept = bounded.events();
        assert_eq!(kept, &all[all.len() - kept.len()..], "{round}");
        assert_eq!(
            bounded.events_dropped(),
            (all.len() - kept.len()) as u64,
            "{round}"
        );
        assert_eq!(bounded.closures(), full.closures());
        assert_eq!(bounded.open_frames(), full.open_frames());
        assert_eq!(bounded.frames(), full.frames());
        assert_eq!(bounded.is_open(), full.is_open());
        assert_eq!(bounded.state(), full.state());
    }
    assert!(full.events().len() > 4 * limit.get());
    assert!(bounded.events_dropped() > 0);
    assert!(bounded.closures() > 4 * limit.get() as u64 / 2);
}

#[test]
fn a_limit_set_late_drops_the_oldest_at_once() {
    let mut g = gate();
    cycles(&mut g, 10);
    let all = g.events().to_vec();
    g.limit_events(NonZeroUsize::new(5).unwrap());
    assert_eq!(g.events(), &all[all.len() - 5..]);
    assert_eq!(g.events_dropped(), (all.len() - 5) as u64);
}

#[test]
fn the_first_bad_observation_retracts_without_waiting_for_audio() {
    for (reading, frame, reason) in [
        (MuteReading::Unknown, 96_000, Closed::Unknown),
        (MuteReading::Muted, 96_000, Closed::Muted),
        (MuteReading::Unmuted, 95_040, Closed::OutOfOrder),
        (MuteReading::Unmuted, 104_640, Closed::Stale),
    ] {
        let mut g = Gate::new(policy(), vec![0]);
        for _ in 0..100 {
            step(&mut g, Some(MuteReading::Unmuted), &mut [vec![12345; 960]]);
        }
        assert!(g.is_open());
        let before = g.closures();
        g.observe(common::at(frame, reading));
        assert_eq!(g.state(), Err(reason));
        assert!(!g.is_open());
        assert_eq!(g.closures(), before + 1);
        assert!(
            matches!(g.events().last(), Some(Event::Closed { frame: 96_000, reason: why, retracted }) if *why == reason && *retracted == policy().retention())
        );
        let mut next = [vec![12345; 960]];
        step(&mut g, None, &mut next);
        assert!(next[0].iter().all(|v| *v == 0));
        assert_eq!(g.closures(), before + 1);
    }
}

#[test]
fn a_gate_without_microphones_never_works_out_its_delay() {
    let policy = Policy {
        max_reading_age: usize::MAX,
        ..policy()
    };
    let mut gate = Gate::new(policy, Vec::new());
    let mut block = vec![vec![7; 3]];
    gate.process(&mut block);
    assert_eq!(block, [[7; 3]]);
}
