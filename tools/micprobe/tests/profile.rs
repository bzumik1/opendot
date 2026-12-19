mod common;

use common::{ROUNDING, at, at_rate};
use micprobe::frame::{Layout, Sku};
use micprobe::mute::{
    Closed, Event, Evidence, Gate, MuteReading, Policy, Profile, SYNTHETIC_LATENCY_MS,
};
use micprobe::mute_sensor::Polarity;
use micprobe::split::Pipeline;
use micprobe::timeline::{Anchor, AudioClock};
use std::num::NonZeroU32;

const BLOCK: usize = 960;
const RATE: u32 = 96_000;

fn proven(polarity: Polarity, bound_ms: u32) -> Evidence {
    Evidence {
        polarity,
        latency_bound_ms: NonZeroU32::new(bound_ms),
    }
}

struct Confirmed {
    gate: Gate,
    k: usize,
}

impl Confirmed {
    fn new(policy: Policy) -> Confirmed {
        Confirmed {
            gate: Gate::new(policy, vec![0]),
            k: 0,
        }
    }

    fn frame(&self) -> usize {
        self.k * BLOCK
    }

    fn block(&mut self, hardware: Option<(usize, MuteReading)>) -> Vec<i32> {
        let f = self.frame();
        let end = Anchor {
            frame: self.gate.frames() + BLOCK as u64,
            ..Anchor::nominal((f + BLOCK) as u64, RATE)
        };
        self.gate.anchor(end);
        self.gate.observe(at(f, MuteReading::Unmuted));
        if let Some((taken, reading)) = hardware {
            self.gate.confirm_simulated(at(taken, reading));
        }
        let mut block = vec![vec![7; BLOCK]];
        self.gate.process(&mut block);
        self.k += 1;
        block.remove(0)
    }

    fn confirmed(&mut self) -> Vec<i32> {
        self.block(Some((self.frame(), MuteReading::Unmuted)))
    }

    fn open() -> Confirmed {
        let policy = Policy::simulated(RATE, proven(Polarity::SetMeansMuted, 120));
        let mut live = Confirmed::new(policy);
        for _ in 0..60 {
            live.confirmed();
        }
        assert!(live.gate.is_open());
        live
    }
}

#[test]
fn the_live_profile_without_full_evidence_never_opens() {
    for evidence in [
        Evidence::NONE,
        proven(Polarity::SetMeansMuted, 0),
        proven(Polarity::SetMeansUnmuted, 0),
        proven(Polarity::Unverified, 120),
    ] {
        for policy in [
            Policy::live(RATE, evidence),
            Policy::simulated(RATE, evidence),
        ] {
            assert_eq!(policy.switch_latency(), None);
            let mut live = Confirmed::new(policy);
            for _ in 0..300 {
                assert!(live.confirmed().iter().all(|&v| v == 0));
                assert_eq!(live.gate.state(), Err(Closed::Unproven), "{evidence:?}");
            }
            assert_eq!(live.gate.open_frames(), 0);
            assert!(live.gate.events().is_empty());
        }
    }
}

#[test]
fn the_live_rules_open_only_with_evidence_and_hardware_confirmations() {
    let live = Confirmed::open();
    let hold = live.gate.policy().open_hold + ROUNDING;
    assert_eq!(live.gate.events(), [Event::Opened { frame: hold as u64 }]);

    let policy = live.gate.policy();
    assert_eq!(policy.profile.name(), "simulated");
    let mut cache_only = Confirmed::new(policy);
    for _ in 0..300 {
        assert!(cache_only.block(None).iter().all(|&v| v == 0));
        assert_eq!(cache_only.gate.state(), Err(Closed::HardwareUnconfirmed));
    }
    assert_eq!(cache_only.gate.open_frames(), 0);
}

#[test]
fn a_hardware_reading_that_is_not_a_fresh_unmuted_closes_at_once_and_restarts_the_hold() {
    use MuteReading::{Muted, Unknown, Unmuted};
    type Case = (fn(usize) -> usize, MuteReading, Closed);
    let cases: [Case; 6] = [
        (|f| f, Muted, Closed::Muted),
        (|f| f, Unknown, Closed::HardwareUnconfirmed),
        (|f| f - BLOCK, Unmuted, Closed::OutOfOrder),
        (|f| f - 20 * BLOCK, Unmuted, Closed::OutOfOrder),
        (|f| f + 12 * BLOCK, Unmuted, Closed::Unsynced),
        (|_| 0, Muted, Closed::Muted),
    ];
    for (k, (taken, reading, reason)) in cases.into_iter().enumerate() {
        let mut live = Confirmed::open();
        let f = live.frame();
        assert!(
            live.block(Some((taken(f), reading)))
                .iter()
                .all(|&v| v == 0)
        );
        assert!(!live.gate.is_open(), "case {k}");
        assert!(
            matches!(live.gate.events().last(), Some(Event::Closed { frame, reason: r, .. })
            if *frame == f as u64 && *r == reason),
            "case {k}: {:?}",
            live.gate.events()
        );
        let again = live.frame();
        while !live.gate.is_open() {
            assert!(live.confirmed().iter().all(|&v| v == 0));
        }
        assert_eq!(
            live.gate.events().last(),
            Some(&Event::Opened {
                frame: (again + live.gate.policy().open_hold + ROUNDING) as u64
            }),
            "case {k}"
        );
    }
}

#[test]
fn hardware_confirmations_that_stop_close_within_the_reading_age() {
    let mut live = Confirmed::open();
    let last = live.frame() - BLOCK;
    while live.gate.is_open() {
        live.block(None);
    }
    let Some(&Event::Closed { frame, reason, .. }) = live.gate.events().last() else {
        panic!("{:?}", live.gate.events());
    };
    assert_eq!(reason, Closed::HardwareUnconfirmed);
    assert!(frame as usize <= last + live.gate.policy().max_reading_age);
    for _ in 0..100 {
        live.block(None);
    }
    assert_eq!(live.gate.state(), Err(Closed::HardwareUnconfirmed));
}

#[test]
fn a_hardware_mute_closes_the_synthetic_profile_too() {
    let mut live = Confirmed::new(Policy::synthetic(RATE));
    for _ in 0..60 {
        live.block(None);
    }
    assert!(live.gate.is_open());
    live.block(Some((live.frame(), MuteReading::Muted)));
    assert!(!live.gate.is_open());
}

#[test]
fn an_xrun_forgets_the_hardware_confirmation() {
    let mut live = Confirmed::open();
    live.gate.xrun();
    live.block(None);
    live.block(None);
    assert_eq!(live.gate.state(), Err(Closed::HardwareUnconfirmed));
}

#[test]
fn the_reference_offset_follows_the_configured_retention() {
    let layout = |rate| Layout {
        rate,
        ..Layout::ul9(Sku::Tlv320adc5140)
    };
    let mut seen = Vec::new();
    for rate in [48_000, 96_000] {
        for latency_ms in [70, 100, 105, SYNTHETIC_LATENCY_MS, 333] {
            let p = Policy::synthetic_with_latency(rate, latency_ms);
            let Some(pipe) = Pipeline::new(&layout(rate), p, true) else {
                panic!("{rate}");
            };
            let delay = pipe.microphone_delay_frames();
            assert_eq!(delay, p.retention());
            assert_eq!(delay % p.decimation(), 0);
            assert_eq!(pipe.reference_offset(), delay / p.decimation());
            let wanted = u64::from(rate) * u64::from(100 + latency_ms);
            let delay = delay as u64 * 1000;
            assert!(delay >= wanted && delay < wanted + wanted / 1_000 + 12_000);
            seen.push(pipe.reference_offset());
        }
    }
    assert_eq!(seen[5..], [2_721, 3_201, 3_281, 5_602, 6_931]);

    let live = Policy::live(RATE, proven(Polarity::SetMeansMuted, 120));
    let simulated = Policy::simulated(RATE, proven(Polarity::SetMeansMuted, 120));
    let synthetic = Policy::synthetic_with_latency(RATE, 120);
    assert_eq!(live.retention(), synthetic.retention());
    assert_eq!(live.retention(), simulated.retention());
    assert_eq!(
        synthetic.profile,
        Profile::Synthetic { latency_ms: 120 },
        "the margin is named for what it is"
    );
}

#[test]
fn a_policy_for_another_rate_is_refused() {
    let layout = Layout::ul9(Sku::Tlv320adc5140);
    for rate in [44_100, 48_000, 95_999, 192_000] {
        assert!(Pipeline::new(&layout, Policy::synthetic(rate), true).is_none());
    }
    assert!(Pipeline::new(&layout, Policy::synthetic(RATE), true).is_some());
}

struct Stream {
    gate: Gate,
    walls: Vec<f64>,
    uncertainty_ns: u64,
}

impl Stream {
    fn new(uncertainty_ns: u64) -> Stream {
        Stream {
            gate: Gate::new(Policy::synthetic(RATE), vec![0]),
            walls: vec![0.0],
            uncertainty_ns,
        }
    }

    fn block(&mut self, ppm: f64, lost: usize, error_ns: i64) {
        let start = *self.walls.last().unwrap();
        let end = start + (BLOCK as f64 / (1.0 + ppm * 1e-6)) + lost as f64;
        let ns = |frames: f64| (frames * 1e9 / f64::from(RATE)) as u64;
        self.gate.anchor(Anchor {
            frame: self.gate.frames() + BLOCK as u64,
            mono_ns: ns(end).saturating_add_signed(error_ns),
            uncertainty_ns: self.uncertainty_ns,
        });
        self.gate.observe(micprobe::timeline::TimedReading {
            reading: MuteReading::Unmuted,
            taken_ns: ns(start),
        });
        self.gate.process(&mut [vec![7; BLOCK]]);
        self.walls.push(end);
    }

    fn closed_by(&self) -> Option<Closed> {
        self.gate.events().iter().find_map(|e| match e {
            Event::Closed { reason, .. } => Some(*reason),
            _ => None,
        })
    }
}

#[test]
fn drift_that_adds_up_below_the_step_limit_closes() {
    for ppm in [-5_000.0, -1_000.0, -600.0, 600.0, 1_000.0, 5_000.0] {
        let mut s = Stream::new(0);
        for _ in 0..100 {
            s.block(0.0, 0, 0);
        }
        assert!(s.gate.is_open());
        let step = BLOCK as f64 * f64::abs(ppm) * 1e-6;
        assert!(step < s.gate.policy().max_sync_error as f64 / 10.0);
        let excess = BLOCK as f64 * (f64::abs(ppm) - 500.0) * 1e-6;
        let slack = 4.0 + 100.0 * BLOCK as f64 * 500e-6;
        let mut blocks = 0;
        while s.closed_by().is_none() {
            s.block(ppm, 0, 0);
            blocks += 1;
            assert!(f64::from(blocks) * excess < slack, "{ppm} ppm: {blocks}");
        }
        assert_eq!(s.closed_by(), Some(Closed::Unsynced), "{ppm} ppm");
    }
}

#[test]
fn a_few_frames_lost_again_and_again_close() {
    for (lost, every) in [(60, usize::MAX), (4, 1), (2, 1)] {
        let mut s = Stream::new(0);
        for _ in 0..40 {
            s.block(0.0, 0, 0);
        }
        assert!(s.gate.is_open());
        for k in 0..200 {
            let now = if every == usize::MAX {
                k == 0
            } else {
                k % every == 0
            };
            s.block(0.0, if now { lost } else { 0 }, 0);
        }
        assert_eq!(
            s.closed_by(),
            Some(Closed::Unsynced),
            "{lost} every {every}"
        );
    }
}

#[test]
fn uncertain_anchors_keep_the_gate_closed_until_the_rate_is_known() {
    for (uncertainty_ms, from_s, to_s) in [(1, 3.9, 4.6), (2, 7.9, 8.6)] {
        let mut s = Stream::new(uncertainty_ms * 1_000_000);
        while !s.gate.is_open() {
            s.block(0.0, 0, 0);
            if s.gate.frames() > RATE.into() && !s.gate.is_open() {
                assert_eq!(s.gate.state(), Err(Closed::RateUnqualified));
            }
            assert!(s.gate.frames() < 20 * u64::from(RATE));
        }
        let Some(&Event::Opened { frame }) = s.gate.events().first() else {
            panic!("{:?}", s.gate.events());
        };
        let seconds = frame as f64 / f64::from(RATE);
        assert!(
            (from_s..to_s).contains(&seconds),
            "{uncertainty_ms} ms: {seconds}"
        );

        s.gate.xrun();
        let restart = s.gate.frames();
        assert!(!s.gate.is_open());
        while !s.gate.is_open() {
            s.block(0.0, 0, 0);
            assert!(s.gate.frames() < restart + 20 * u64::from(RATE));
        }
        let again = (s.gate.frames() - restart) as f64 / f64::from(RATE);
        assert!(again > from_s, "{uncertainty_ms} ms: {again}");
    }
}

#[test]
fn anchors_within_their_uncertainty_do_not_close_and_outside_it_do() {
    for (error_ns, stays) in [(900_000, true), (4_000_000, false)] {
        let mut s = Stream::new(1_000_000);
        for k in 0..1_500i64 {
            s.block(0.0, 0, if k % 2 == 0 { error_ns } else { -error_ns } / 2);
        }
        assert_eq!(s.closed_by().is_none() && s.gate.is_open(), stays);
    }
}

#[test]
fn an_anchor_far_ahead_of_the_block_closes() {
    let p = Policy::synthetic(RATE);
    for (ahead, open) in [(p.max_anchor_lead, true), (p.max_anchor_lead + 1, false)] {
        let mut s = Stream::new(0);
        for _ in 0..60 {
            s.block(0.0, 0, 0);
        }
        let f = s.gate.frames() as usize;
        s.gate
            .anchor(Anchor::nominal((f + BLOCK + ahead) as u64, RATE));
        s.gate.observe(at(f, MuteReading::Unmuted));
        s.gate.process(&mut [vec![7; BLOCK]]);
        assert_eq!(s.gate.is_open(), open, "{ahead}");
        if !open {
            assert_eq!(s.gate.state(), Err(Closed::Unsynced));
        }
    }
}

#[test]
fn the_clock_qualifies_by_baseline_and_forgets_it_on_a_break() {
    let mut c = AudioClock::new(RATE, 480, 500);
    let qualified_at = |c: &mut AudioClock, from: u64| {
        (0..1_000)
            .map(|k| from + k * 960)
            .find(|&f| c.set(Anchor::nominal(f, RATE)) && c.qualified())
            .unwrap()
            - from
    };
    assert_eq!(qualified_at(&mut c, 0), 4_800);
    assert!(!c.set(Anchor::nominal(0, RATE)));
    assert!(!c.qualified());
    assert_eq!(qualified_at(&mut c, 960), 3_840);
    c.lose();
    assert!(!c.qualified());
    assert_eq!(c.locate(0), None);
    assert_eq!(c.covered_until(), None);
}

#[test]
fn a_reading_far_from_the_anchor_is_placed_within_the_rate_limit() {
    let mut c = AudioClock::new(RATE, 480, 500);
    assert!(c.set(Anchor::nominal(96_000, RATE)));
    let span = c
        .locate(at_rate(0, MuteReading::Unmuted, RATE).taken_ns)
        .unwrap();
    assert_eq!((span.earliest, span.latest), (-48, 48));
}
