mod common;

use common::{ROUNDING, at, at_rate, chunks, open_at};
use micprobe::frame::{Capture, FULL_SCALE, Layout, Sku};
use micprobe::ident::Verdict;
use micprobe::mute::{Closed, Event, Gate, MuteReading, Policy};
use micprobe::mute_sensor::ReadingQueue;
use micprobe::report::{MIC_PAIR_LAG_LIMIT, Options, RefProof, analyze};
use micprobe::split::Pipeline;
use micprobe::synth::{Rng, Scene, render};
use micprobe::timeline::{Anchor, TimedReading};

const MS: usize = 96;

fn tlv() -> Layout {
    Layout::ul9(Sku::Tlv320adc5140)
}

struct Released {
    samples: Vec<usize>,
    open_at_press: bool,
}

#[derive(Clone)]
struct Run {
    rate: u32,
    frames: usize,
    poll: usize,
    phase: usize,
    latency: usize,
    backlog: usize,
    muted: (usize, usize),
    losses: Vec<(usize, usize, bool)>,
    stamp_on_delivery: bool,
}

impl Run {
    fn new(poll_ms: usize) -> Run {
        Run {
            rate: 96_000,
            frames: 2_000 * MS,
            poll: poll_ms * MS,
            phase: 0,
            latency: Policy::synthetic(96_000).switch_latency().unwrap(),
            backlog: 0,
            muted: (1_200 * MS, usize::MAX),
            losses: Vec::new(),
            stamp_on_delivery: false,
        }
    }

    fn is_muted(&self, wall: usize) -> bool {
        (self.muted.0..self.muted.1).contains(&wall)
    }

    fn released(&self, mut delay: impl FnMut(usize) -> usize) -> Released {
        let mut gate = Gate::new(Policy::synthetic(self.rate), vec![0]);
        let mut pending: Vec<(usize, TimedReading)> = (self.phase..self.frames)
            .step_by(self.poll)
            .map(|t| {
                let reading = if t
                    .checked_sub(self.latency)
                    .is_some_and(|s| self.is_muted(s))
                {
                    MuteReading::Muted
                } else {
                    MuteReading::Unmuted
                };
                (t + delay(t), at_rate(t, reading, self.rate))
            })
            .collect();
        let mut queue = ReadingQueue::new(64);
        let mut out = Vec::new();
        let mut walls = Vec::new();
        let mut wall = 0;
        while wall < self.frames {
            let mut block = Vec::new();
            let start = wall;
            let mut xrun = false;
            while block.len() < MS {
                if let Some(&(_, len, reported)) = self.losses.iter().find(|l| l.0 == wall) {
                    wall += len;
                    xrun |= reported;
                }
                block.push(wall as i32 + 1);
                walls.push(wall);
                wall += 1;
            }
            if xrun {
                gate.xrun();
            }
            let end = gate.frames() + block.len() as u64;
            gate.anchor(Anchor {
                frame: end,
                ..Anchor::nominal(wall as u64, self.rate)
            });
            let now = wall + self.backlog;
            pending.retain(|&(due, timed)| {
                if due <= now {
                    queue.push(timed);
                }
                due > now
            });
            for timed in queue.drain() {
                gate.observe(if self.stamp_on_delivery {
                    at_rate(start, timed.reading, self.rate)
                } else {
                    timed
                });
            }
            let mut block = vec![block];
            gate.process(&mut block);
            out.extend(
                block[0]
                    .iter()
                    .filter(|&&v| v != 0)
                    .map(|&v| v as usize - 1),
            );
        }
        let press = walls.partition_point(|&w| w < self.muted.0);
        Released {
            samples: out,
            open_at_press: press < walls.len() && open_at(gate.events(), press as u64),
        }
    }

    fn leaked(&self, released: &Released) -> usize {
        released
            .samples
            .iter()
            .filter(|&&s| self.is_muted(s))
            .count()
    }
}

#[test]
fn r1_delivery_stamps_leak_what_the_queue_delays() {
    for delay_ms in [5, 10, 20, 40] {
        let worst = (0..99)
            .map(|phase| {
                let run = Run {
                    phase: phase * MS + 1,
                    muted: (1_200 * MS + 2, usize::MAX),
                    stamp_on_delivery: true,
                    ..Run::new(99)
                };
                run.leaked(&run.released(|_| delay_ms * MS))
            })
            .max()
            .unwrap();
        assert!(
            ((delay_ms - 1) * MS - 16..=delay_ms * MS).contains(&worst),
            "delay {delay_ms} ms leaked {worst} frames"
        );
    }
}

#[test]
fn r1_acquisition_stamps_release_nothing_captured_after_the_press() {
    for delay_ms in [5, 10, 20, 40] {
        for (poll_ms, must_release) in [(99, false), (50, true), (10, true)] {
            for phase in (0..poll_ms).step_by(3) {
                let run = Run {
                    phase: phase * MS,
                    ..Run::new(poll_ms)
                };
                let released = run.released(|_| delay_ms * MS);
                assert_eq!(
                    run.leaked(&released),
                    0,
                    "poll {poll_ms} delay {delay_ms} phase {phase}"
                );
                assert_eq!(
                    (!released.samples.is_empty(), released.open_at_press),
                    (must_release, must_release),
                    "poll {poll_ms} delay {delay_ms} phase {phase}"
                );
            }
        }
    }
}

#[test]
fn r1_a_queue_that_slows_down_around_the_press_does_not_leak() {
    for (slow_from, stays_open) in [(1_100, false), (1_200, true)] {
        for delay_ms in [5, 10, 20, 40] {
            for phase in 0..99 {
                let run = Run {
                    phase: phase * MS,
                    ..Run::new(99)
                };
                let released = run.released(|t| if t < slow_from * MS { 0 } else { delay_ms * MS });
                assert!(released.samples.len() > 100 * MS);
                assert_eq!(run.leaked(&released), 0, "delay {delay_ms} phase {phase}");
                assert_eq!(
                    released.open_at_press, stays_open,
                    "slow from {slow_from} delay {delay_ms} phase {phase}"
                );
            }
        }
    }
}

#[test]
fn r1_random_timing_backlog_and_lost_frames_do_not_leak() {
    let mut rng = Rng::new(28);
    let mut below = |n: usize| ((rng.uniform() + 1.0) / 2.0 * n as f64) as usize;
    let (mut releasing, mut just_opened, mut closed) = (0, 0, 0);
    for case in 0..900 {
        let press = 900 * MS + below(400 * MS);
        let loss = press - 120 * MS + below(240 * MS);
        let run = Run {
            poll: 1 + below(if case % 2 == 0 { 99 } else { 25 } * MS),
            phase: below(50 * MS),
            latency: below(Policy::synthetic(96_000).switch_latency().unwrap() + 1),
            backlog: below(60 * MS),
            muted: (press, press + 100 * MS + below(300 * MS)),
            losses: match case % 3 {
                0 => vec![],
                1 => vec![(loss, 1 + below(5 * MS), false)],
                _ => vec![(loss, 1 + below(30 * MS), below(2) == 0)],
            },
            ..Run::new(99)
        };
        let jitter = 1 + below(40 * MS);
        let released = run.released(|_| below(jitter));
        assert_eq!(run.leaked(&released), 0, "case {case}");
        match (
            released.open_at_press,
            released.samples.iter().any(|&s| s < press),
        ) {
            (true, true) => releasing += 1,
            (true, false) => just_opened += 1,
            (false, _) => closed += 1,
        }
    }
    println!("releasing {releasing}, just opened {just_opened}, closed {closed}");
    assert!(releasing >= 300, "{releasing} {just_opened} {closed}");
}

#[test]
fn r1_no_leak_at_44100() {
    let rate = 44_100;
    let policy = Policy::synthetic(rate);
    for delay in [220, 441, 882, 1_764] {
        for phase in (0..2_205).step_by(147) {
            let run = Run {
                rate,
                frames: 2 * rate as usize,
                poll: 2_205,
                phase,
                latency: policy.switch_latency().unwrap(),
                muted: (50_001, usize::MAX),
                ..Run::new(50)
            };
            let released = run.released(|_| delay);
            assert!(released.open_at_press && !released.samples.is_empty());
            assert_eq!(run.leaked(&released), 0, "delay {delay} phase {phase}");
        }
    }
}

struct Live {
    gate: Gate,
    frame: usize,
}

impl Live {
    fn open() -> Live {
        let mut live = Live {
            gate: Gate::new(Policy::synthetic(96_000), vec![0]),
            frame: 0,
        };
        for _ in 0..61 {
            live.block(Some(0));
        }
        assert!(live.gate.is_open());
        live
    }

    fn feed(&mut self, readings: &[TimedReading]) -> Vec<i32> {
        self.gate
            .anchor(Anchor::nominal((self.frame + 960) as u64, 96_000));
        for &r in readings {
            self.gate.observe(r);
        }
        let mut block = vec![vec![7; 960]];
        self.gate.process(&mut block);
        self.frame += 960;
        block.remove(0)
    }

    fn block(&mut self, age: Option<usize>) -> Vec<i32> {
        let r = age.map(|a| at(self.frame - a, MuteReading::Unmuted));
        self.feed(r.as_slice())
    }

    fn assert_closed_then_full_hold(&mut self, reason: Closed) {
        assert_eq!(self.gate.state(), Err(reason));
        let p = self.gate.policy();
        let from = self.frame;
        while !self.gate.is_open() {
            assert!(self.block(Some(0)).iter().all(|&v| v == 0));
            assert!(self.frame < from + 2 * p.open_hold, "never reopened");
        }
        let opened = self.gate.events().last().copied();
        assert_eq!(
            opened,
            Some(Event::Opened {
                frame: (from + p.open_hold + ROUNDING) as u64
            })
        );
    }
}

#[test]
fn r1_bad_reading_times_close_and_need_a_new_hold() {
    let cases: [(i64, Closed); 4] = [
        (-9_600, Closed::OutOfOrder),
        (-960, Closed::OutOfOrder),
        (960 + 9_601, Closed::Unsynced),
        (96_000_000, Closed::Unsynced),
    ];
    for (offset, reason) in cases {
        let mut live = Live::open();
        let taken = (live.frame as i64 + offset) as usize;
        let out = live.feed(&[at(taken, MuteReading::Unmuted)]);
        assert!(out.iter().all(|&v| v == 0), "{offset}");
        live.assert_closed_then_full_hold(reason);
    }
}

#[test]
fn r1_an_old_reading_never_starts_a_hold() {
    let mut live = Live::open();
    for _ in 0..12 {
        live.block(None);
    }
    assert_eq!(live.gate.state(), Err(Closed::Stale));
    let out = live.block(Some(9_600));
    assert!(out.iter().all(|&v| v == 0));
    live.assert_closed_then_full_hold(Closed::Stale);
}

#[test]
fn r1_a_late_unmuted_cannot_override_a_newer_muted() {
    let mut live = Live::open();
    let f = live.frame;
    live.feed(&[at(f, MuteReading::Muted), at(f - 480, MuteReading::Unmuted)]);
    live.assert_closed_then_full_hold(Closed::OutOfOrder);
}

#[test]
fn r1_a_muted_reading_closes_whatever_its_time() {
    for taken in [0, 58_560, 96_000_000] {
        let mut live = Live::open();
        let out = live.feed(&[at(taken, MuteReading::Muted)]);
        assert!(out.iter().all(|&v| v == 0));
        assert!(!live.gate.is_open());
        live.block(Some(0));
        assert_eq!(live.gate.state(), Err(Closed::Settling));
    }
}

#[test]
fn r1_xrun_closes_and_refuses_readings_from_before_it() {
    let mut live = Live::open();
    let before = live.frame + 10;
    live.gate.xrun();
    assert_eq!(live.gate.state(), Err(Closed::Xrun));
    let out = live.feed(&[at(before, MuteReading::Unmuted)]);
    assert!(out.iter().all(|&v| v == 0));
    live.assert_closed_then_full_hold(Closed::Unsynced);
}

#[test]
fn r1_unclear_synchronisation_closes() {
    let anchors = |f: u64| {
        let good = Anchor::nominal(f + 960, 96_000);
        [
            Anchor {
                mono_ns: good.mono_ns + 6_000_000,
                ..good
            },
            Anchor {
                mono_ns: good.mono_ns - 20_000_000,
                ..good
            },
            Anchor {
                frame: f - 960,
                ..good
            },
            Anchor {
                uncertainty_ns: 6_000_000,
                ..good
            },
        ]
    };
    for k in 0..4 {
        let mut live = Live::open();
        live.gate.anchor(anchors(live.frame as u64)[k]);
        assert!(!live.gate.is_open(), "{k}");
        assert_eq!(live.gate.state(), Err(Closed::Unsynced), "{k}");
        let mut block = vec![vec![7; 960]];
        live.gate.process(&mut block);
        assert!(block[0].iter().all(|&v| v == 0), "{k}");
    }
}

#[test]
fn r1_frames_without_an_anchor_are_not_released() {
    let mut live = Live::open();
    let f = live.frame as u64;
    let mut block = vec![vec![7; 960]];
    live.gate.process(&mut block);
    assert!(block[0].iter().all(|&v| v == 0));
    assert_eq!(live.gate.state(), Err(Closed::Unsynced));
    assert!(live.gate.events().contains(&Event::Closed {
        frame: f,
        reason: Closed::Unsynced,
        retracted: live.gate.policy().retention()
    }));
    let mut unanchored = Gate::new(Policy::synthetic(96_000), vec![0]);
    unanchored.observe(at(0, MuteReading::Unmuted));
    unanchored.process(&mut [vec![7; 48_000]]);
    assert_eq!(unanchored.open_frames(), 0);
    assert_eq!(unanchored.state(), Err(Closed::Unsynced));
}

#[test]
fn r1_a_wide_gap_between_readings_restarts_the_hold() {
    let mut live = Live::open();
    let f = live.frame;
    live.gate
        .anchor(Anchor::nominal((f + 9_600) as u64, 96_000));
    live.gate.observe(at(f + 9_500, MuteReading::Unmuted));
    let mut block = vec![vec![7; 960]];
    live.gate.process(&mut block);
    assert_eq!(live.gate.state(), Err(Closed::Settling));
    assert!(block[0].iter().all(|&v| v == 0));
}

#[test]
fn r1_anchor_uncertainty_ages_the_reading() {
    let p = Policy::synthetic(96_000);
    let mut g = Gate::new(p, vec![0]);
    let sure = Anchor::nominal(9_600, 96_000);
    g.anchor(Anchor {
        uncertainty_ns: 2_000_000,
        ..sure
    });
    g.observe(at(0, MuteReading::Unmuted));
    g.process(&mut [vec![7; p.max_reading_age - 197]]);
    assert_eq!(g.state(), Err(Closed::RateUnqualified));
    g.process(&mut [vec![7; 1]]);
    assert_eq!(g.state(), Err(Closed::Stale));
}

#[test]
fn r1_the_sensor_stamps_before_it_reads() {
    use micprobe::mute_sensor::{MuteSensor, Opener, Polarity, SwitchDevice};
    use std::cell::Cell;
    use std::io;
    struct Slow<'a>(&'a Cell<u64>);
    impl<'a> Opener for Slow<'a> {
        type Device = Slow<'a>;
        fn open(&mut self) -> io::Result<Slow<'a>> {
            Ok(Slow(self.0))
        }
    }
    impl SwitchDevice for Slow<'_> {
        fn name(&mut self) -> io::Result<String> {
            Ok(String::new())
        }
        fn event_types(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            buf.fill(0xff);
            Ok(buf.len())
        }
        fn switch_codes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.event_types(buf)
        }
        fn cached_switch_state(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.set(self.0.get() + 1_000);
            buf.fill(0);
            Ok(buf.len())
        }
    }
    let now = Cell::new(5);
    let mut s = MuteSensor::new(Slow(&now), Polarity::SetMeansMuted);
    let r = s.read_timed(|| now.get());
    assert_eq!((r.reading, r.taken_ns), (MuteReading::Unmuted, 5));
}

fn proof(cap: &Capture) -> (Verdict, RefProof, String) {
    let a = analyze(
        cap,
        &tlv(),
        &Options {
            mute: MuteReading::Unmuted,
            expected_frames: None,
            trailing_bytes: 0,
        },
    );
    (a.verdict, a.proof.clone(), a.to_string())
}

#[test]
fn r2_an_early_noisy_microphone_copy_is_not_a_reference() {
    for lead in 0..=MIC_PAIR_LAG_LIMIT as usize {
        for source in 0..3 {
            let mut s = Scene::idle(Sku::Tlv320adc5140, 1.0);
            s.near_end = Scene::by_name("double-talk", s.sku, 1.0).unwrap().near_end;
            let mut cap = render(&s).capture;
            let mut rng = Rng::new(lead as u64 + 1);
            let src = cap.channels[source].clone();
            for (i, v) in cap.channels[4].iter_mut().enumerate() {
                let noise = (rng.gauss() * 0.0005 * FULL_SCALE) as i32;
                *v = src
                    .get(i + lead)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(noise);
            }
            let (verdict, proof, text) = proof(&cap);
            assert!(
                matches!(proof, RefProof::Unproven(_)),
                "lead {lead} of ch{source}: {proof:?}"
            );
            assert_ne!(verdict, Verdict::Consistent);
            assert!(!text.contains("reference_proof=proven"));
        }
    }
}

#[test]
fn r2_even_an_echo_like_reference_is_not_attributed_to_dl2() {
    let mut cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    let (verdict, proof_real, text) = proof(&cap);
    assert_eq!(verdict, Verdict::Unverifiable);
    assert_eq!(proof_real, RefProof::EchoCompatible { channel: 4 });
    assert!(text.contains("origin=unattributed"), "{text}");
    let lead = 40;
    let src = cap.channels[0].clone();
    let mut rng = Rng::new(3);
    for (i, v) in cap.channels[4].iter_mut().enumerate() {
        let noise = (rng.gauss() * 0.0005 * FULL_SCALE) as i32;
        *v = src
            .get(i + lead)
            .copied()
            .unwrap_or(0)
            .saturating_add(noise);
    }
    assert_eq!(proof(&cap).0, Verdict::Unverifiable);
}

fn live_pipeline(cap: &Capture, block: usize) -> (Pipeline, Vec<Vec<f32>>) {
    let mut pipe = Pipeline::new(&tlv(), Policy::synthetic(96_000), true).unwrap();
    let mut out = vec![Vec::new(); 3];
    let mut f = 0;
    for c in chunks(cap, block) {
        pipe.anchor(Anchor::nominal((f + c[0].len()) as u64, 96_000));
        pipe.observe(at(f, MuteReading::Unmuted));
        for (o, w) in out.iter_mut().zip(pipe.process(&c).wideband) {
            o.extend(w);
        }
        f += c[0].len();
    }
    (pipe, out)
}

#[test]
fn r3_a_cut_of_some_microphones_closes_the_live_path() {
    let p = Policy::synthetic(96_000);
    let (from, to) = (72_000, 72_000 + 600 * MS);
    for cut in [&[0usize][..], &[1], &[2], &[0, 1], &[0, 2], &[1, 2]] {
        let mut cap = render(&Scene::playback(Sku::Tlv320adc5140, 2.0)).capture;
        for &m in cut {
            cap.channels[m][from..to].fill(0);
        }
        let (pipe, out) = live_pipeline(&cap, 960);
        let detected = from + p.suspect_zero_run - 1;
        let events = pipe.gate().events();
        assert!(
            events.contains(&Event::PartialCut {
                frame: detected as u64,
                silent: cut.len()
            }),
            "{cut:?} {events:?}"
        );
        assert!(events.contains(&Event::Closed {
            frame: detected as u64,
            reason: Closed::PartialCut,
            retracted: p.retention()
        }));
        assert_eq!(
            events.last(),
            Some(&Event::Opened {
                frame: (to - 1 + p.open_hold) as u64
            })
        );
        let reopened = to - 1 + p.open_hold + p.retention();
        for ch in &out {
            assert!(ch[detected / 960 * 960..reopened].iter().all(|&v| v == 0.0));
            assert!(ch[reopened..].iter().any(|&v| v != 0.0));
        }
        let last = (0..detected / 960 * 960)
            .rev()
            .find(|&i| out.iter().any(|c| c[i] != 0.0))
            .unwrap();
        assert!(last - p.retention() < from);
    }
}

#[test]
fn intervals_round_towards_safety() {
    let p = Policy::synthetic(44_100);
    assert_eq!(p.open_hold, 11_025);
    assert_eq!(p.max_reading_age, 4_410);
    assert_eq!(p.switch_latency().unwrap(), 11_031);
    assert_eq!(p.suspect_zero_run, 2_205);
    assert_eq!(p.retention(), 15_441);
    for rate in [8_000u64, 11_025, 22_050, 44_100, 48_000, 88_200, 96_000] {
        let p = Policy::synthetic(rate as u32);
        assert!(p.open_hold as u64 * 1000 >= rate * 250, "{rate}");
        assert!(p.switch_latency().unwrap() as u64 * 1000 >= rate * 250);
        assert!(p.max_reading_age as u64 * 1000 <= rate * 100);
        assert!(p.suspect_zero_run as u64 * 1000 <= rate * 50);
        assert!(p.suspect_zero_run < p.retention());
    }
}

#[test]
fn malformed_blocks_fault_instead_of_panicking() {
    let good = || vec![vec![7; 960]; 6];
    let mut short_mic = good();
    short_mic[1].truncate(100);
    let mut empty_mic = good();
    empty_mic[0].clear();
    let mut short_ref = good();
    short_ref[5].truncate(959);
    let mut long_unwired = good();
    long_unwired[3].push(1);
    for bad in [
        short_mic,
        empty_mic,
        short_ref,
        long_unwired,
        good()[..2].to_vec(),
        good()[..5].to_vec(),
        Vec::new(),
    ] {
        let mut cap = Capture::silent(96_000, 6, 57_600);
        cap.channels.iter_mut().for_each(|c| c.fill(7));
        let (mut pipe, _) = live_pipeline(&cap, 960);
        assert!(pipe.gate().is_open());
        let mut gate = pipe.gate().clone();
        let out = pipe.process(&bad);
        assert_eq!(pipe.gate().state(), Err(Closed::Fault));
        assert_eq!(out.voice_mics.len(), 3);
        assert!(
            out.wideband
                .iter()
                .chain(&out.voice_mics)
                .all(Vec::is_empty)
        );

        if bad.len() != 5 {
            let mut block = bad.clone();
            gate.process(&mut block);
            assert_eq!(gate.state(), Err(Closed::Fault));
            assert!(block.iter().take(3).flatten().all(|&v| v == 0));
        }

        let mut opened = None;
        for k in 60..100 {
            let f = k * 960;
            pipe.anchor(Anchor::nominal((f + 960) as u64, 96_000));
            pipe.observe(at(f, MuteReading::Unmuted));
            pipe.process(&good());
            if pipe.gate().is_open() && opened.is_none() {
                opened = Some(f);
            }
        }
        assert_eq!(opened, Some(61 * 960 + 24_000));
    }
}

#[test]
fn analysis_of_uneven_channels_is_forced_closed() {
    let mut cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    cap.channels[2].truncate(90_000);
    let a = analyze(
        &cap,
        &tlv(),
        &Options {
            mute: MuteReading::Unmuted,
            expected_frames: None,
            trailing_bytes: 0,
        },
    );
    assert!(a.uneven);
    assert_eq!(a.frames, 90_000);
    assert_eq!(a.verdict, Verdict::Mismatch);
    assert_eq!(a.gate.final_state, "closed:fault");
    assert!(a.to_string().contains("input=uneven-channels"));
}
