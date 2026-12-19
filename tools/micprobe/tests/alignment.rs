mod common;

use common::at;
use micprobe::decimate::{Decimator, VOICE_BETA, VOICE_CUTOFF_HZ, VOICE_TAPS, kaiser_lowpass};
use micprobe::frame::{FULL_SCALE, Layout, Sku};
use micprobe::mute::{MuteReading, Policy};
use micprobe::split::Pipeline;
use micprobe::synth::Rng;
use micprobe::timeline::Anchor;

const MS: usize = 96;
const FACTOR: usize = 6;
const LOUD: f64 = 5e8;
const FAINT: i32 = 3;

struct Plan {
    frames: usize,
    mutes: Vec<(usize, usize)>,
    xruns: Vec<usize>,
    malformed: Vec<usize>,
    faint_from: usize,
}

impl Plan {
    fn one_mute(from: usize, to: usize, tail: usize) -> Plan {
        Plan {
            frames: to + tail,
            mutes: vec![(from, to)],
            xruns: Vec::new(),
            malformed: Vec::new(),
            faint_from: usize::MAX,
        }
    }

    fn muted(&self, f: usize) -> bool {
        self.mutes.iter().any(|&(a, b)| (a..b).contains(&f))
    }
}

struct Segment {
    start: usize,
    wide: Vec<f32>,
    mic: Vec<f32>,
    refr: Vec<f32>,
    closed: Vec<bool>,
}

struct Outcome {
    signal: Vec<i32>,
    segments: Vec<Segment>,
    opens: usize,
}

fn segment(start: usize) -> Segment {
    Segment {
        start,
        wide: Vec::new(),
        mic: Vec::new(),
        refr: Vec::new(),
        closed: Vec::new(),
    }
}

fn signal(plan: &Plan, len: usize) -> Vec<i32> {
    let mut rng = Rng::new(51);
    (0..len)
        .map(|i| {
            if i >= plan.faint_from {
                i as i32 % FAINT + 1
            } else {
                (rng.gauss() * LOUD) as i32 | 1
            }
        })
        .collect()
}

fn drive(plan: &Plan, mut size: impl FnMut(usize) -> usize) -> Outcome {
    let policy = Policy::synthetic(96_000);
    let mut pipe = Pipeline::new(&Layout::ul9(Sku::Tlv320adc5140), policy, true).unwrap();
    let signal = signal(plan, plan.frames + 8_192);
    let mut segments = vec![segment(0)];
    let (mut f, mut k, mut opens) = (0, 0, 0);
    while f < plan.frames {
        let n = size(k);
        let live = signal[f..f + n].to_vec();
        let block = vec![
            live.clone(),
            live.clone(),
            live.clone(),
            vec![0; n],
            live.clone(),
            live,
        ];
        if plan.xruns.contains(&k) {
            pipe.xrun();
            segments.push(segment(f));
        }
        if plan.malformed.contains(&k) {
            let mut uneven = block.clone();
            uneven[4].pop();
            let out = pipe.process(&uneven);
            assert!(
                out.voice_mics
                    .iter()
                    .chain(&out.voice_refs)
                    .chain(&out.wideband)
                    .all(Vec::is_empty)
            );
            segments.push(segment(f));
        }
        pipe.anchor(Anchor {
            frame: pipe.gate().frames() + n as u64,
            ..Anchor::nominal((f + n) as u64, 96_000)
        });
        pipe.observe(at(
            f,
            if plan.muted(f) {
                MuteReading::Muted
            } else {
                MuteReading::Unmuted
            },
        ));
        let before = pipe.gate().closures();
        let was_open = pipe.gate().is_open();
        let out = pipe.process(&block);
        opens += usize::from(!was_open && pipe.gate().is_open());
        let closed = !pipe.gate().is_open() || pipe.gate().closures() != before;
        let s = segments.last_mut().unwrap();
        let emitted = (s.wide.len() + n) / FACTOR - s.wide.len() / FACTOR;
        for v in out.voice_mics.iter().chain(&out.voice_refs) {
            assert_eq!(v.len(), emitted, "block {k} of {n} at {f}");
        }
        assert!(out.wideband.iter().all(|w| w.len() == n));
        assert!(out.voice_mics.iter().all(|m| m == &out.voice_mics[0]));
        assert!(out.voice_refs.iter().all(|r| r == &out.voice_refs[0]));
        s.wide.extend(&out.wideband[0]);
        s.mic.extend(&out.voice_mics[0]);
        s.refr.extend(&out.voice_refs[0]);
        s.closed.extend(vec![closed; emitted]);
        f += n;
        k += 1;
    }
    Outcome {
        signal,
        segments,
        opens,
    }
}

fn convolve(x: &[f64]) -> Vec<f32> {
    let taps = kaiser_lowpass(VOICE_TAPS, VOICE_CUTOFF_HZ, 96_000.0, VOICE_BETA);
    (FACTOR - 1..x.len())
        .step_by(FACTOR)
        .map(|end| {
            taps.iter()
                .enumerate()
                .map(|(k, t)| t * if k <= end { x[end - k] } else { 0.0 })
                .sum::<f64>() as f32
        })
        .collect()
}

fn verify(name: &str, plan: &Plan, size: impl FnMut(usize) -> usize, opens: usize) {
    let policy = Policy::synthetic(96_000);
    let lag = policy.retention() / FACTOR;
    assert_eq!(lag * FACTOR, policy.retention());
    let o = drive(plan, size);
    assert_eq!(o.opens, opens, "{name}");
    let mut in_step = 0;
    for s in &o.segments {
        let input: Vec<f64> = o.signal[s.start..s.start + s.wide.len()]
            .iter()
            .map(|&v| f64::from(v) / FULL_SCALE)
            .collect();
        assert!(s.refr == convolve(&input), "{name}: reference");
        for (i, &w) in s.wide.iter().enumerate().filter(|(_, w)| **w != 0.0) {
            let source = i.checked_sub(policy.retention()).unwrap();
            assert_eq!(w, input[source] as f32, "{name}: wideband {i}");
            assert!(!plan.muted(s.start + source), "{name}: wideband {i}");
        }
        let released: Vec<f64> = s.wide.iter().map(|&v| f64::from(v)).collect();
        let exact: Vec<f64> = released
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                if v == 0.0 {
                    0.0
                } else {
                    input[i - policy.retention()]
                }
            })
            .collect();
        let oracle = convolve(&exact);
        for (m, &got) in s.mic.iter().enumerate() {
            let want = if s.closed[m] { 0.0 } else { oracle[m] };
            assert_eq!(got, want, "{name}: voice {m}");
            let end = m * FACTOR + FACTOR - 1;
            if end >= VOICE_TAPS - 1
                && released[end + 1 - VOICE_TAPS..=end]
                    .iter()
                    .all(|&v| v != 0.0)
                && !s.closed[m]
            {
                assert_eq!(got, s.refr[m - lag], "{name}: lag at {m}");
                in_step += 1;
            }
        }
    }
    assert!(in_step > 500 * opens, "{name}: {in_step}");
}

#[test]
fn microphones_and_reference_keep_one_phase_through_a_mute() {
    let plan = Plan::one_mute(900 * MS + 7, 1_100 * MS + 1, 900 * MS);
    for n in [1, 5, 100, 512, 959, 960, 961, 1_000, 1_024, 2_048] {
        verify(&format!("block {n}"), &plan, |_| n, 2);
    }
}

#[test]
fn one_short_read_does_not_move_the_phase() {
    let plan = Plan::one_mute(800 * MS, 1_200 * MS, 700 * MS);
    for short in [10, 60, 82, 100, 130, 160] {
        verify(
            &format!("959 at block {short}"),
            &plan,
            |k| if k == short { 959 } else { 960 },
            2,
        );
    }
}

#[test]
fn jittered_blocks_and_repeated_mutes_keep_the_phase() {
    for seed in 0..12 {
        let mut rng = Rng::new(seed);
        let mut below = |n: usize| ((rng.uniform() + 1.0) / 2.0 * n as f64) as usize;
        let mut mutes = Vec::new();
        let mut f = 0;
        for _ in 0..4 {
            f += 700 * MS + below(200 * MS);
            let end = f + 1 + below(300 * MS);
            mutes.push((f, end.max(f + 4_000)));
            f = end.max(f + 4_000);
        }
        let plan = Plan {
            frames: f + 700 * MS,
            mutes,
            ..Plan::one_mute(0, 0, 0)
        };
        verify(&format!("seed {seed}"), &plan, |_| 1 + below(2_900), 5);
    }
}

#[test]
fn long_mutes_do_not_accumulate_an_offset() {
    for (n, seconds) in [(100, 5), (512, 20), (959, 20), (1_000, 60), (1_024, 20)] {
        let plan = Plan::one_mute(700 * MS, (700 + 1_000 * seconds) * MS, 700 * MS);
        verify(&format!("block {n}, {seconds} s"), &plan, |_| n, 2);
    }
}

#[test]
fn an_xrun_or_a_malformed_block_restarts_both_streams_together() {
    for n in [100, 959, 960, 1_000, 1_024] {
        let at_block = 700 * MS / n + 1;
        let muted = Plan::one_mute(600 * MS, 1_000 * MS, 700 * MS);
        let open = Plan::one_mute(0, 0, 1_500 * MS);
        for (name, base, opens) in [("open", open, 2), ("muted", muted, 2)] {
            for malformed in [false, true] {
                let plan = Plan {
                    xruns: if malformed { vec![] } else { vec![at_block] },
                    malformed: if malformed { vec![at_block] } else { vec![] },
                    frames: base.frames,
                    mutes: base.mutes.clone(),
                    ..Plan::one_mute(0, 0, 0)
                };
                verify(
                    &format!("{name} block {n} malformed {malformed}"),
                    &plan,
                    |_| n,
                    opens,
                );
            }
        }
    }
}

#[test]
fn nothing_from_before_the_mute_is_heard_after_it() {
    let pressed = 900 * MS;
    let faint_from = 1_100 * MS;
    let taps = kaiser_lowpass(VOICE_TAPS, VOICE_CUTOFF_HZ, 96_000.0, VOICE_BETA);
    let gain: f64 = taps.iter().map(|t| t.abs()).sum();
    let bound = (f64::from(FAINT) / FULL_SCALE * gain * 1.000_001) as f32;
    for n in [1, 100, 512, 959, 960, 1_000, 1_024] {
        let plan = Plan {
            faint_from,
            ..Plan::one_mute(pressed, faint_from, 900 * MS)
        };
        let o = drive(&plan, |_| n);
        let s = &o.segments[0];
        let loud = s.mic[..pressed / FACTOR]
            .iter()
            .fold(0f32, |a, v| a.max(v.abs()));
        assert!(loud > 0.1, "block {n}");
        let after = &s.mic[(pressed + 2 * n) / FACTOR..];
        let heard = after.iter().filter(|v| **v != 0.0).count();
        assert!(heard > 1_000, "block {n}: {heard}");
        assert!(after.iter().all(|v| v.abs() <= bound), "block {n}");
    }
}

#[test]
fn clearing_keeps_the_phase_and_restarting_drops_it() {
    for consumed in 0..13 {
        let mut d = Decimator::to_voice(96_000).unwrap();
        d.run(&vec![1.0; consumed]);
        assert_eq!(d.phase(), consumed % FACTOR);
        d.clear_history();
        assert_eq!(d.phase(), consumed % FACTOR);
        assert!(d.run(&[0.0; 600]).iter().all(|&v| v == 0.0));
        assert_eq!(d.phase(), consumed % FACTOR);
        d.run(&[1.0]);
        d.restart();
        assert_eq!(d.phase(), 0);
        assert!(d.run(&[0.0; 600]).iter().all(|&v| v == 0.0));
    }
}
