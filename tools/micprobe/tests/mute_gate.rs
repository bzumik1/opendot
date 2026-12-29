mod common;

use common::chunks;
use micprobe::frame::{Layout, Sku};
use micprobe::mute::{Closed, Event, Gate, MuteReading, Policy, SW_MUTE_DEVICE};
use micprobe::synth::{Rng, Scene, render};

fn policy() -> Policy {
    Policy::for_rate(96_000)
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
fn switch_bits_parse_with_unknown_as_the_default() {
    assert_eq!(MuteReading::from_switch_bits(None), MuteReading::Unknown);
    assert_eq!(
        MuteReading::from_switch_bits(Some(&[0xff])),
        MuteReading::Unknown
    );
    let mut bits = [0u8; 2];
    assert_eq!(
        MuteReading::from_switch_bits(Some(&bits)),
        MuteReading::Unmuted
    );
    bits[SW_MUTE_DEVICE / 8] |= 1 << (SW_MUTE_DEVICE % 8);
    assert_eq!(
        MuteReading::from_switch_bits(Some(&bits)),
        MuteReading::Muted
    );
    assert_eq!(
        MuteReading::from_switch_bits(Some(&[0xff, 0xbf])),
        MuteReading::Unmuted
    );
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
        g.observe(MuteReading::Unknown);
        g.process(&mut c);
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
        g.observe(MuteReading::Unmuted);
        g.process(&mut c);
        for (o, x) in out.iter_mut().zip(c) {
            o.extend(x);
        }
    }
    assert_eq!(
        g.events()[0],
        Event::Opened {
            frame: p.open_hold as u64
        }
    );
    let first_open = p.open_hold;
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
        g.observe(if k * 960 < mute_at {
            MuteReading::Unmuted
        } else {
            MuteReading::Muted
        });
        g.process(&mut c);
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
    g.observe(MuteReading::Unmuted);
    let mut a = cap.channels.clone();
    g.process(&mut a);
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
        g.observe(MuteReading::Unmuted);
        g.process(&mut c);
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
    let frames = 96_000 * 3;
    let mut rng = Rng::new(99);
    let mut g = Gate::new(p, vec![0]);
    let mut open = Vec::with_capacity(frames);
    let mut unmuted = Vec::with_capacity(frames);
    let mut reading = MuteReading::Unknown;
    let mut released = Vec::new();
    let mut f = 0;
    while f < frames {
        let n = (((rng.uniform() + 1.0) * 6000.0) as usize + 1).min(frames - f);
        let r = match ((rng.uniform() + 1.0) * 2.5) as u32 {
            0 => MuteReading::Muted,
            1 => MuteReading::Unknown,
            _ => MuteReading::Unmuted,
        };
        let refresh = rng.uniform() > -0.9;
        for i in f..f + n {
            if i == f && refresh || (i - f) % 4800 == 0 && refresh {
                g.observe(r);
                reading = r;
            }
            let mut one = vec![vec![i as i32 + 1]];
            g.process(&mut one);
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

#[test]
fn a_block_that_panics_does_not_shorten_the_delay() {
    let policy = Policy {
        open_hold: 0,
        max_reading_age: 2,
        assumed_switch_latency: 2,
        suspect_zero_run: 100,
        nonzero_while_muted: 100,
    };
    let mut gate = Gate::new(policy, vec![0, 1]);
    let next = |gate: &mut Gate, value: i32| {
        gate.observe(MuteReading::Unmuted);
        let mut block = vec![vec![value], vec![value]];
        gate.process(&mut block);
        [block[0][0], block[1][0]]
    };
    for value in 1..=10 {
        next(&mut gate, value);
    }
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        gate.process(&mut [vec![777], vec![]]);
    }));
    assert!(panicked.is_err());
    assert_eq!(
        [11, 12, 13, 14].map(|v| next(&mut gate, v)),
        [[8, 7], [9, 8], [10, 9], [777, 10]]
    );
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
