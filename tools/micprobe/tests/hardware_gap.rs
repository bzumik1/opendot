mod common;

use common::at;
use micprobe::frame::{FULL_SCALE, Layout, Sku};
use micprobe::mute::{Closed, Event, Evidence, Gate, MuteReading, Policy};
use micprobe::mute_sensor::Polarity;
use micprobe::split::Pipeline;
use micprobe::timeline::Anchor;
use std::num::NonZeroU32;

const RATE: u32 = 96_000;
const BLOCK: usize = 960;
const MS: usize = 96;
const BOUND_MS: u32 = 120;

const PROOF: Evidence = Evidence {
    polarity: Polarity::SetMeansMuted,
    latency_bound_ms: NonZeroU32::new(BOUND_MS),
};

struct Run {
    gate: Gate,
    uncertainty_ns: u64,
}

impl Run {
    fn new(policy: Policy, uncertainty_ns: u64) -> Run {
        Run {
            gate: Gate::new(policy, vec![0]),
            uncertainty_ns,
        }
    }

    fn open(uncertainty_ns: u64) -> Run {
        let mut run = Run::new(Policy::simulated(RATE, PROOF), uncertainty_ns);
        while !run.gate.is_open() {
            run.fresh();
            assert!(run.frame() < 20 * RATE as usize);
        }
        for _ in 0..40 {
            run.fresh();
        }
        assert!(run.gate.is_open());
        run
    }

    fn frame(&self) -> usize {
        self.gate.frames() as usize
    }

    fn fresh(&mut self) -> Vec<i32> {
        self.block(&[(self.frame(), MuteReading::Unmuted)])
    }

    fn prepare(&mut self, hardware: &[(usize, MuteReading)]) {
        let f = self.frame();
        self.gate.anchor(Anchor {
            uncertainty_ns: self.uncertainty_ns,
            ..Anchor::nominal((f + BLOCK) as u64, RATE)
        });
        for &(taken, reading) in hardware {
            self.gate.confirm_simulated(at(taken, reading));
        }
    }

    fn block(&mut self, hardware: &[(usize, MuteReading)]) -> Vec<i32> {
        self.prepare(hardware);
        let f = self.frame();
        self.gate.observe(at(f, MuteReading::Unmuted));
        let mut block = vec![(f + 1..=f + BLOCK).map(|v| v as i32).collect()];
        self.gate.process(&mut block);
        block.remove(0)
    }

    fn closes(&self) -> usize {
        self.gate
            .events()
            .iter()
            .filter(|e| matches!(e, Event::Closed { .. }))
            .count()
    }

    fn gap(&mut self, gap: usize) -> usize {
        let last = self.frame();
        self.fresh();
        while self.frame() + 2 * BLOCK <= last + 100 * MS {
            self.block(&[]);
        }
        assert!(self.gate.is_open());
        self.prepare(&[(last + gap, MuteReading::Unmuted)]);
        last
    }
}

fn assert_closed_and_requalified(run: &mut Run, reason: Closed) {
    let f = run.frame();
    let retention = run.gate.policy().retention();
    assert!(!run.gate.is_open());
    assert_eq!(run.gate.state(), Err(reason));
    assert_eq!(
        run.gate.events().last(),
        Some(&Event::Closed {
            frame: f as u64,
            reason,
            retracted: retention,
        })
    );
    while !run.gate.is_open() {
        assert!(run.fresh().iter().all(|&v| v == 0));
    }
    let Some(&Event::Opened { frame }) = run.gate.events().last() else {
        panic!("{:?}", run.gate.events());
    };
    let opened = frame as usize;
    assert!(opened >= f + run.gate.policy().open_hold);
    let mut released = None;
    while released.is_none() {
        released = run.fresh().into_iter().find(|&v| v != 0);
    }
    assert!(released.unwrap() as usize > opened);
}

#[test]
fn a_gap_of_99_ms_stays_open_and_one_of_100_or_101_ms_closes_at_the_confirmation() {
    let mut run = Run::open(0);
    run.gap(99 * MS);
    assert!(run.gate.is_open());
    let out = run.block(&[]);
    assert!(run.gate.is_open() && out.iter().all(|&v| v != 0));
    assert_eq!(run.closes(), 0);

    for ms in [100, 101] {
        let mut run = Run::open(0);
        run.gap(ms * MS);
        assert_closed_and_requalified(&mut run, Closed::HardwareUnconfirmed);
    }
}

#[test]
fn the_uncertainty_of_the_anchor_counts_against_the_gap() {
    for (ms, open) in [(97, true), (98, false), (99, false)] {
        let mut run = Run::open(1_000_000);
        run.gap(ms * MS);
        assert_eq!(run.gate.is_open(), open, "{ms} ms");
        if !open {
            assert_closed_and_requalified(&mut run, Closed::HardwareUnconfirmed);
        }
    }
}

#[test]
fn a_reversed_repeated_or_unplaceable_confirmation_closes_before_the_next_block() {
    use MuteReading::{Muted, Unknown, Unmuted};
    type Case = (fn(usize) -> usize, MuteReading, Closed);
    let cases: [Case; 5] = [
        (|last| last - MS, Unmuted, Closed::OutOfOrder),
        (|last| last, Unmuted, Closed::OutOfOrder),
        (|last| last + 300 * MS, Unmuted, Closed::Unsynced),
        (|last| last + MS, Unknown, Closed::HardwareUnconfirmed),
        (|last| last + MS, Muted, Closed::Muted),
    ];
    for (taken, reading, reason) in cases {
        let mut run = Run::open(0);
        let last = run.frame();
        run.fresh();
        run.prepare(&[(taken(last), reading)]);
        assert_closed_and_requalified(&mut run, reason);
    }
}

#[test]
fn a_gap_hidden_behind_later_confirmations_in_one_batch_closes() {
    let mut run = Run::open(0);
    let last = run.gap(50 * MS);
    let f = run.frame() as u64;
    let out = run.block(&[
        (last + 150 * MS, MuteReading::Unmuted),
        (last + 151 * MS, MuteReading::Unmuted),
        (last + 152 * MS, MuteReading::Unmuted),
    ]);
    assert!(out.iter().all(|&v| v == 0));
    assert!(matches!(
        run.gate.events().last(),
        Some(&Event::Closed { frame, reason: Closed::HardwareUnconfirmed, .. }) if frame == f
    ));
}

#[test]
fn simulated_confirmations_never_open_the_live_profile() {
    let mut run = Run::new(Policy::live(RATE, PROOF), 0);
    for _ in 0..300 {
        assert!(run.fresh().iter().all(|&v| v == 0));
        assert_eq!(run.gate.state(), Err(Closed::HardwareUnconfirmed));
    }
    assert_eq!(run.gate.open_frames(), 0);
    assert!(run.gate.events().is_empty());
}

#[derive(Default)]
struct Outcome {
    released: usize,
    leaked: usize,
    longest_gap: usize,
    closed: bool,
}

fn stalled(policy: Policy, block: usize, queue: usize, stall: usize, phase: usize) -> Outcome {
    let layout = Layout::ul9(Sku::Tlv320adc5140);
    let mut pipe = Pipeline::new(&layout, policy, true).unwrap();
    let start = 1_200 * MS + phase;
    let pressed = start + MS / 2..start + stall - MS / 2;
    let mut next = 0;
    let mut last = None;
    let mut out = Outcome::default();
    for first in (0..1_900 * MS).step_by(block) {
        let end = first + block;
        pipe.anchor(Anchor::nominal(end as u64, RATE));
        while next <= end + queue {
            let reading = if pressed.contains(&next) {
                MuteReading::Muted
            } else {
                MuteReading::Unmuted
            };
            pipe.confirm_simulated(at(next, reading));
            pipe.observe(at(next, MuteReading::Unmuted));
            if pipe.gate().is_open() {
                out.longest_gap = out.longest_gap.max(next - last.unwrap_or(next));
            }
            last = Some(next);
            next += if next == start { stall } else { MS };
            if next < start && next + MS > start {
                next = start;
            }
        }
        let channel: Vec<i32> = (first + 1..=end).map(|v| (v as i32) << 8).collect();
        let released = pipe.process(&vec![channel; layout.channels()]);
        for &v in released.wideband[0].iter().filter(|&&v| v != 0.0) {
            let source = (f64::from(v) * FULL_SCALE / 256.0).round() as usize - 1;
            out.released += 1;
            out.leaked += usize::from(pressed.contains(&source));
        }
    }
    out.closed = pipe
        .gate()
        .events()
        .iter()
        .any(|e| matches!(e, Event::Closed { .. }));
    out
}

#[test]
fn a_press_hidden_in_a_gap_behind_an_89_ms_queue_is_not_released() {
    let policy = Policy::simulated(RATE, PROOF);
    for (block, queue) in [(960, 89), (960, 80), (4_800, 0), (4_800, 40)] {
        for stall in [100, 101, 149, 189, 198, 200] {
            for phase in [0, 3 * MS, 5 * MS + 7] {
                let o = stalled(policy, block, queue * MS, stall * MS, phase);
                let case = format!("block {block}, queue {queue} ms, stall {stall} ms, {phase}");
                assert!(o.released > 100 * MS, "{case}");
                assert!(o.closed, "{case}");
                assert_eq!(o.leaked, 0, "{case}");
                assert!(o.longest_gap < 100 * MS, "{case}: {}", o.longest_gap);
            }
        }
    }
}

#[test]
fn limit_a_press_between_two_confirmations_less_than_100_ms_apart_leaks_whole() {
    for stall in [20, 60, 99] {
        let policy = Policy::simulated(RATE, PROOF);
        let o = stalled(policy, BLOCK, 0, stall * MS, 0);
        assert!(!o.closed, "{stall} ms");
        assert_eq!(o.leaked, (stall - 1) * MS, "{stall} ms");
    }
}
