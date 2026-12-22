use opendot_peripherals::{
    Error,
    tap::{Config, Detector, Tap, Vector},
};
use std::{f64::consts::PI, time::Duration};

const G: f64 = 9.81;
const INTERVALS: [u64; 4] = [10, 60, 80, 90];
const PHASES: [f64; 4] = [0.0, 0.21, 0.5, 0.79];
const CLIP: f64 = 20.08;

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }

    fn centered(&mut self, amplitude: f64) -> f64 {
        (self.next() * 2.0 - 1.0) * amplitude
    }
}

#[derive(Clone, Copy)]
enum Part {
    Rect {
        start: f64,
        width: f64,
        axis: usize,
        amp: f64,
    },
    Bump {
        start: f64,
        width: f64,
        axis: usize,
        amp: f64,
    },
    Ring {
        start: f64,
        axis: usize,
        amp: f64,
        freq: f64,
        tau: f64,
    },
    Wave {
        start: f64,
        end: f64,
        axis: usize,
        amp: f64,
        freq: f64,
    },
    Ramp {
        start: f64,
        duration: f64,
        axis: usize,
        amp: f64,
    },
}

impl Part {
    fn value(self, t: f64) -> (usize, f64) {
        match self {
            Part::Rect {
                start,
                width,
                axis,
                amp,
            } => (
                axis,
                if t >= start && t < start + width {
                    amp
                } else {
                    0.0
                },
            ),
            Part::Bump {
                start,
                width,
                axis,
                amp,
            } => (
                axis,
                if t >= start && t < start + width {
                    amp * (PI * (t - start) / width).sin()
                } else {
                    0.0
                },
            ),
            Part::Ring {
                start,
                axis,
                amp,
                freq,
                tau,
            } => (
                axis,
                if t >= start {
                    amp * (-(t - start) / tau).exp() * (2.0 * PI * freq * (t - start)).cos()
                } else {
                    0.0
                },
            ),
            Part::Wave {
                start,
                end,
                axis,
                amp,
                freq,
            } => (
                axis,
                if t >= start && t < end {
                    amp * (2.0 * PI * freq * (t - start)).sin()
                } else {
                    0.0
                },
            ),
            Part::Ramp {
                start,
                duration,
                axis,
                amp,
            } => (axis, amp * ((t - start) / duration).clamp(0.0, 1.0)),
        }
    }
}

#[derive(Clone, Default)]
struct Signal {
    parts: Vec<Part>,
    tilt: Option<(f64, f64, f64)>,
    noise: f64,
    clip: Option<f64>,
}

impl Signal {
    fn new() -> Self {
        Signal::default()
    }

    fn with(mut self, part: Part) -> Self {
        self.parts.push(part);
        self
    }

    fn noisy(mut self, noise: f64) -> Self {
        self.noise = noise;
        self
    }

    fn tilted(mut self, start: f64, duration: f64, degrees: f64) -> Self {
        self.tilt = Some((start, duration, degrees.to_radians()));
        self
    }

    fn clipped(mut self) -> Self {
        self.clip = Some(CLIP);
        self
    }

    fn at(&self, t: f64) -> Vector {
        let angle = self.tilt.map_or(0.0, |(start, duration, angle)| {
            angle * ((t - start) / duration).clamp(0.0, 1.0)
        });
        let mut v = [0.0, G * angle.sin(), G * angle.cos()];
        for part in &self.parts {
            let (axis, value) = part.value(t);
            v[axis] += value;
        }
        if let Some(limit) = self.clip {
            v = v.map(|a| a.clamp(-limit, limit));
        }
        v
    }
}

fn rect(start: f64, axis: usize, amp: f64, interval: u64) -> Part {
    Part::Rect {
        start,
        width: (interval as f64 * 1.5e-3).max(0.02),
        axis,
        amp,
    }
}

fn wave(start: f64, end: f64, axis: usize, amp: f64, freq: f64) -> Part {
    Part::Wave {
        start,
        end,
        axis,
        amp,
        freq,
    }
}

struct Trial {
    detector: Detector,
    signal: Signal,
    rng: Xorshift,
    step: u64,
    phase: u64,
    base: Duration,
    index: u64,
    shift: u64,
    log: Vec<(f64, Tap)>,
}

impl Trial {
    fn new(interval: u64, phase: f64, signal: Signal) -> Trial {
        Trial::with(Detector::default(), interval, phase, signal)
    }

    fn with(detector: Detector, interval: u64, phase: f64, signal: Signal) -> Trial {
        let step = interval * 1_000_000;
        Trial {
            detector,
            signal,
            rng: Xorshift(0x2545_F491_4F6C_DD1D),
            step,
            phase: (step as f64 * phase) as u64,
            base: Duration::ZERO,
            index: 0,
            shift: 0,
            log: Vec::new(),
        }
    }

    fn seeded(mut self, seed: u64) -> Trial {
        self.rng = Xorshift(seed);
        self
    }

    fn based(mut self, base: Duration) -> Trial {
        self.base = base;
        self
    }

    fn time(&self) -> u64 {
        self.phase + self.index * self.step + self.shift
    }

    fn seconds(&self) -> f64 {
        self.time() as f64 / 1e9
    }

    fn at(&self, ns: u64) -> Duration {
        self.base + Duration::from_nanos(ns)
    }

    fn record(&mut self, ns: u64, tap: Option<Tap>) {
        if let Some(tap) = tap {
            self.log.push((ns as f64 / 1e9, tap));
        }
    }

    fn sample(&mut self) {
        let ns = self.time();
        let mut v = self.signal.at(ns as f64 / 1e9);
        if self.signal.noise > 0.0 {
            for a in &mut v {
                *a += self.rng.centered(self.signal.noise);
            }
        }
        self.feed(v);
    }

    fn feed(&mut self, acceleration: Vector) {
        let ns = self.time();
        self.index += 1;
        let tap = self.detector.update(self.at(ns), acceleration);
        self.record(ns, tap);
    }

    fn update_at(&mut self, ns: u64, acceleration: Vector) {
        let tap = self.detector.update(self.at(ns), acceleration);
        self.record(ns, tap);
    }

    fn until(&mut self, seconds: f64) {
        while self.seconds() < seconds {
            self.sample();
        }
    }

    fn watch(&mut self, seconds: f64, mut check: impl FnMut(&Detector, f64)) {
        while self.seconds() < seconds {
            let t = self.seconds();
            self.sample();
            check(&self.detector, t);
        }
    }

    fn skip(&mut self, gap_ms: u64) {
        self.shift += gap_ms * 1_000_000 - self.step;
    }

    fn taps(&self) -> Vec<Tap> {
        self.log.iter().map(|(_, tap)| *tap).collect()
    }

    fn times(&self) -> Vec<f64> {
        self.log.iter().map(|(at, _)| *at).collect()
    }
}

fn each(mut check: impl FnMut(u64, f64)) {
    for interval in INTERVALS {
        for phase in PHASES {
            check(interval, phase);
        }
    }
}

fn late(interval: u64) -> f64 {
    2.0 * interval as f64 / 1000.0 + 1e-6
}

#[test]
fn a_single_tap_on_each_axis_and_sign_is_one_single_after_the_double_window() {
    each(|interval, phase| {
        for noise in [0.0, 0.1] {
            for axis in 0..3 {
                for sign in [1.0, -1.0] {
                    let signal = Signal::new()
                        .with(rect(2.0, axis, 8.0 * sign, interval))
                        .noisy(noise);
                    let mut trial = Trial::new(interval, phase, signal);
                    trial.until(4.0);
                    let context = format!("dt {interval} phase {phase} axis {axis} sign {sign}");
                    assert_eq!(trial.taps(), [Tap::Single], "{context}");
                    let at = trial.times()[0];
                    assert!(
                        (2.5..=2.5 + late(interval)).contains(&at),
                        "{context}: at {at}"
                    );
                    assert!(!trial.detector.moving(), "{context}");
                    assert!(trial.detector.ready(), "{context}");
                }
            }
        }
    });
}

#[test]
fn a_half_sine_spike_of_thirty_milliseconds_is_one_single_at_any_phase() {
    for phase in [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9] {
        for axis in 0..3 {
            let signal = Signal::new().with(Part::Bump {
                start: 2.0,
                width: 0.03,
                axis,
                amp: 9.0,
            });
            let mut trial = Trial::new(10, phase, signal);
            trial.until(4.0);
            assert_eq!(trial.taps(), [Tap::Single], "phase {phase} axis {axis}");
        }
    }
}

fn wide(interval: u64, phase: f64, width: f64) -> Trial {
    let signal = Signal::new().with(Part::Rect {
        start: 2.0,
        width,
        axis: 2,
        amp: 8.0,
    });
    let mut trial = Trial::new(interval, phase, signal);
    trial.until(5.0);
    trial
}

#[test]
fn a_tap_of_100_ms_is_a_single_and_a_push_of_300_ms_is_movement_at_every_interval() {
    for interval in [10, 20, 60, 70, 80, 90] {
        for step in 0..40 {
            let phase = f64::from(step) / 40.0;
            let context = format!("dt {interval} phase {phase}");
            let tap = wide(interval, phase, 0.1);
            assert_eq!(tap.taps(), [Tap::Single], "{context}");
            assert!(!tap.detector.moving(), "{context}");
            let push = wide(interval, phase, 0.3);
            assert_eq!(push.taps(), [], "{context}");
            assert!(push.detector.moving(), "{context}");
        }
    }
}

#[test]
fn two_taps_a_short_time_apart_are_one_double_and_no_single() {
    let mut bad = Vec::new();
    each(|interval, phase| {
        let gaps: &[f64] = if interval == 10 {
            &[0.25, 0.3, 0.35, 0.4, 0.45]
        } else {
            &[0.3, 0.35]
        };
        for &gap in gaps {
            for noise in [0.0, 0.1] {
                let signal = Signal::new()
                    .with(rect(2.0, 2, 8.0, interval))
                    .with(rect(2.0 + gap, 2, -8.0, interval))
                    .noisy(noise);
                let mut trial = Trial::new(interval, phase, signal);
                trial.until(5.0);
                let context = format!("dt {interval} phase {phase} gap {gap} noise {noise}");
                let at = trial.times().first().copied().unwrap_or(0.0);
                let timely = at >= 2.0 + gap + 0.5 && at <= 2.0 + gap + 0.5 + late(interval);
                if trial.taps() != [Tap::Double] || !timely {
                    bad.push(format!("{context}: {:?}", trial.log));
                }
            }
        }
    });
    assert!(bad.is_empty(), "{bad:#?}");
}

fn two_taps(interval: u64, phase: f64, gap: f64) -> Trial {
    let signal =
        Signal::new()
            .with(rect(2.0, 2, 8.0, interval))
            .with(rect(2.0 + gap, 2, -8.0, interval));
    let mut trial = Trial::new(interval, phase, signal);
    trial.until(5.0);
    trial
}

#[test]
fn two_taps_250_ms_apart_are_one_double_up_to_a_60_ms_interval() {
    let mut bad = Vec::new();
    each(|interval, phase| {
        if interval > 60 {
            return;
        }
        let trial = two_taps(interval, phase, 0.25);
        if trial.taps() != [Tap::Double] {
            bad.push(format!("dt {interval} phase {phase}: {:?}", trial.log));
        }
    });
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn two_taps_one_second_apart_are_two_singles() {
    each(|interval, phase| {
        let signal = Signal::new()
            .with(rect(2.0, 0, 8.0, interval))
            .with(rect(3.0, 1, -8.0, interval));
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(5.0);
        let context = format!("dt {interval} phase {phase}");
        assert_eq!(trial.taps(), [Tap::Single, Tap::Single], "{context}");
        let times = trial.times();
        assert!(
            times[0] >= 2.5 && times[0] <= 2.5 + late(interval),
            "{context}"
        );
        assert!(
            times[1] >= 3.5 && times[1] <= 3.5 + late(interval),
            "{context}"
        );
    });
}

#[test]
fn a_double_followed_by_a_single_gives_both() {
    each(|interval, phase| {
        let signal = Signal::new()
            .with(rect(2.0, 2, 8.0, interval))
            .with(rect(2.3, 2, 8.0, interval))
            .with(rect(4.0, 2, 8.0, interval));
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(6.0);
        assert_eq!(
            trial.taps(),
            [Tap::Double, Tap::Single],
            "dt {interval} phase {phase}"
        );
    });
}

#[test]
fn three_taps_in_a_row_are_nothing_and_movement() {
    each(|interval, phase| {
        let gaps: &[f64] = if interval > 60 { &[0.3] } else { &[0.25, 0.3] };
        for &gap in gaps {
            let signal = Signal::new()
                .with(rect(2.0, 2, 8.0, interval))
                .with(rect(2.0 + gap, 2, 8.0, interval))
                .with(rect(2.0 + 2.0 * gap, 2, 8.0, interval));
            let mut trial = Trial::new(interval, phase, signal);
            trial.until(2.0 + 2.0 * gap + 0.4);
            let context = format!("dt {interval} phase {phase} gap {gap}");
            assert!(trial.detector.moving(), "{context}");
            trial.until(9.0);
            assert_eq!(trial.taps(), [], "{context}");
            assert!(!trial.detector.moving(), "{context}");
        }
    });
}

#[test]
fn a_tap_after_the_window_closed_a_group_starts_a_new_one() {
    each(|interval, phase| {
        let spacings = [0.5 + 2.0 * interval as f64 / 1000.0, 0.7, 1.0];
        for spacing in spacings {
            let signal = Signal::new().with(rect(2.0, 2, 8.0, interval)).with(rect(
                2.0 + spacing,
                2,
                8.0,
                interval,
            ));
            let mut trial = Trial::new(interval, phase, signal);
            trial.until(5.0);
            let context = format!("dt {interval} phase {phase} spacing {spacing}");
            assert_eq!(trial.taps(), [Tap::Single, Tap::Single], "{context}");
            let times = trial.times();
            assert!(times[0] >= 2.5, "{context}: {times:?}");
            assert!(times[0] <= 2.0 + spacing + 0.01, "{context}: {times:?}");
            assert!(times[1] >= 2.0 + spacing + 0.5, "{context}: {times:?}");
        }
    });
}

#[test]
fn a_third_tap_beyond_a_double_starts_a_new_group() {
    each(|interval, phase| {
        let signal = Signal::new()
            .with(rect(2.0, 2, 8.0, interval))
            .with(rect(2.35, 2, 8.0, interval))
            .with(rect(3.1, 2, 8.0, interval))
            .with(rect(3.45, 2, 8.0, interval));
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(5.0);
        assert_eq!(
            trial.taps(),
            [Tap::Double, Tap::Double],
            "dt {interval} phase {phase}"
        );
    });
}

#[test]
fn a_damped_ringing_after_the_shock_is_still_one_single() {
    each(|interval, phase| {
        for (amp, freq, tau) in [(4.0, 30.0, 0.03), (2.0, 45.0, 0.02), (3.0, 25.0, 0.025)] {
            for axis in 0..3 {
                let shock = rect(2.0, axis, 8.0, interval);
                let width = (interval as f64 * 1.5e-3).max(0.02);
                let signal = Signal::new().with(shock).with(Part::Ring {
                    start: 2.0 + width,
                    axis,
                    amp,
                    freq,
                    tau,
                });
                let mut trial = Trial::new(interval, phase, signal);
                trial.until(4.0);
                assert_eq!(
                    trial.taps(),
                    [Tap::Single],
                    "dt {interval} phase {phase} ring {amp} {freq} {tau} axis {axis}"
                );
            }
        }
    });
}

#[test]
fn continuous_vibration_is_movement_and_never_a_tap() {
    let mut bad = Vec::new();
    each(|interval, phase| {
        for freq in [20.0, 30.0, 40.0, 47.0] {
            for all_axes in [false, true] {
                let mut signal = Signal::new().with(wave(2.0, 6.0, 2, 4.0, freq));
                if all_axes {
                    signal = signal
                        .with(wave(2.0, 6.0, 0, 4.0, freq))
                        .with(wave(2.0, 6.0, 1, 4.0, freq));
                }
                let mut trial = Trial::new(interval, phase, signal);
                let mut seen = false;
                trial.watch(6.0, |detector, t| {
                    if t > 3.0 {
                        seen |= detector.moving();
                    }
                });
                let context = format!("dt {interval} phase {phase} freq {freq} all {all_axes}");
                let still = trial.detector.moving();
                trial.until(14.0);
                if !seen || !still || !trial.taps().is_empty() {
                    bad.push(format!(
                        "{context}: seen {seen} still {still} taps {:?}",
                        trial.log
                    ));
                }
            }
        }
    });
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn a_vibration_that_is_sampled_to_constant_values_is_invisible_not_a_tap() {
    for (interval, phase, freq) in [
        (10, 0.0, 50.0),
        (60, 0.0, 25.0),
        (60, 0.0, 50.0),
        (60, 0.5, 50.0),
    ] {
        let signal = Signal::new().with(wave(2.0, 6.0, 2, 4.0, freq));
        let mut trial = Trial::new(interval, phase, signal);
        let mut seen = false;
        trial.watch(12.0, |detector, _| seen |= detector.moving());
        assert_eq!(trial.taps(), [], "dt {interval} phase {phase} freq {freq}");
        assert!(!seen, "dt {interval} phase {phase} freq {freq}");
    }
}

#[test]
fn movement_ends_after_the_hold_time() {
    each(|interval, phase| {
        let signal = Signal::new().with(wave(2.0, 3.0, 2, 4.0, 20.0));
        let mut trial = Trial::new(interval, phase, signal);
        let mut last = 0.0;
        let mut first = None;
        trial.watch(12.0, |detector, t| {
            if detector.moving() {
                last = t;
                first.get_or_insert(t);
            }
        });
        let context = format!("dt {interval} phase {phase}: {first:?} {last}");
        assert!(first.unwrap() < 2.5, "{context}");
        assert!((7.7..=8.2).contains(&last), "{context}");
        assert_eq!(trial.taps(), [], "{context}");
    });
}

#[test]
fn a_slow_tilt_is_no_tap_and_a_tap_afterwards_is_detected() {
    each(|interval, phase| {
        let signal = Signal::new()
            .tilted(2.0, 3.0, 90.0)
            .with(rect(8.0, 2, 8.0, interval));
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(7.5);
        let context = format!("dt {interval} phase {phase}");
        assert_eq!(trial.taps(), [], "{context}");
        trial.until(10.0);
        assert_eq!(trial.taps(), [Tap::Single], "{context}");
    });
}

#[test]
fn a_quick_permanent_tilt_is_movement_and_a_tap_afterwards_is_detected() {
    each(|interval, phase| {
        for (duration, degrees) in [(0.1, 90.0), (0.1, -90.0), (0.05, 60.0), (0.1, 30.0)] {
            let signal = Signal::new()
                .tilted(2.0, duration, degrees)
                .with(rect(5.0, 0, 8.0, interval));
            let mut trial = Trial::new(interval, phase, signal);
            trial.until(2.6);
            let context = format!("dt {interval} phase {phase} tilt {duration} {degrees}");
            assert!(trial.detector.moving(), "{context}");
            trial.until(4.9);
            assert_eq!(trial.taps(), [], "{context}");
            trial.until(7.0);
            assert_eq!(trial.taps(), [Tap::Single], "{context}");
        }
    });
}

#[test]
fn being_lifted_or_shaken_is_no_tap() {
    each(|interval, phase| {
        for axis in 0..3 {
            for (amp, freq) in [(5.0, 2.0), (8.0, 1.0), (5.0, 3.0)] {
                let signal = Signal::new().with(wave(2.0, 5.0, axis, amp, freq));
                let mut trial = Trial::new(interval, phase, signal);
                let mut seen = false;
                trial.watch(5.0, |detector, _| seen |= detector.moving());
                let context = format!("dt {interval} phase {phase} axis {axis} {amp} {freq}");
                assert!(seen, "{context}");
                trial.until(12.0);
                assert_eq!(trial.taps(), [], "{context}");
            }
        }
    });
}

#[test]
fn sensor_noise_for_ten_minutes_is_no_tap_no_movement_and_always_ready() {
    for seed in [1, 0x9E37_79B9_7F4A_7C15, 12_345] {
        each(|interval, phase| {
            let signal = Signal::new().noisy(0.15);
            let mut trial = Trial::new(interval, phase, signal).seeded(seed);
            let mut ready_at = None;
            let mut dropped = None;
            let mut moved = None;
            trial.watch(600.0, |detector, t| {
                if detector.ready() {
                    ready_at.get_or_insert(t);
                } else if ready_at.is_some() {
                    dropped.get_or_insert(t);
                }
                if detector.moving() {
                    moved.get_or_insert(t);
                }
            });
            let context = format!("seed {seed} dt {interval} phase {phase}");
            assert!(ready_at.unwrap() < 1.0, "{context}");
            assert_eq!(dropped, None, "{context}");
            assert_eq!(moved, None, "{context}");
            assert_eq!(trial.taps(), [], "{context}");
        });
    }
}

#[test]
fn a_bump_below_the_threshold_is_nothing() {
    each(|interval, phase| {
        for amp in [2.4, 2.0, 1.2, -2.4, -1.5] {
            let signal = Signal::new()
                .with(rect(2.0, 1, amp, interval))
                .with(rect(4.0, 1, 8.0, interval));
            let mut trial = Trial::new(interval, phase, signal);
            trial.until(3.5);
            let context = format!("dt {interval} phase {phase} amp {amp}");
            assert_eq!(trial.taps(), [], "{context}");
            assert!(!trial.detector.moving(), "{context}");
            trial.until(6.0);
            assert_eq!(trial.taps(), [Tap::Single], "{context}");
        }
    });
}

#[test]
fn a_small_permanent_shift_is_nothing_and_does_not_hide_a_later_tap() {
    each(|interval, phase| {
        let signal = Signal::new()
            .with(Part::Ramp {
                start: 2.0,
                duration: 0.001,
                axis: 0,
                amp: 1.8,
            })
            .with(rect(6.0, 2, 8.0, interval));
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(5.5);
        let context = format!("dt {interval} phase {phase}");
        assert_eq!(trial.taps(), [], "{context}");
        trial.until(8.0);
        assert_eq!(trial.taps(), [Tap::Single], "{context}");
    });
}

#[test]
fn a_gradual_ramp_above_the_threshold_is_movement_not_a_tap() {
    each(|interval, phase| {
        for (duration, amp) in [(2.0, 6.0), (1.0, 5.0), (2.0, -6.0), (0.5, 4.0)] {
            let signal = Signal::new().with(Part::Ramp {
                start: 2.0,
                duration,
                axis: 2,
                amp,
            });
            let mut trial = Trial::new(interval, phase, signal);
            let mut seen = false;
            trial.watch(2.0 + duration + 0.5, |detector, _| {
                seen |= detector.moving()
            });
            let context = format!("dt {interval} phase {phase} ramp {duration} {amp}");
            assert!(seen, "{context}");
            trial.until(14.0);
            assert_eq!(trial.taps(), [], "{context}");
        }
    });
}

#[test]
fn a_very_slow_ramp_is_nothing() {
    each(|interval, phase| {
        let signal = Signal::new().with(Part::Ramp {
            start: 2.0,
            duration: 8.0,
            axis: 2,
            amp: 6.0,
        });
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(20.0);
        assert_eq!(trial.taps(), [], "dt {interval} phase {phase}");
    });
}

#[test]
fn a_spike_at_the_start_before_a_baseline_exists_is_nothing() {
    each(|interval, phase| {
        for start in [0.0, 0.05, 0.2, 0.4] {
            let signal = Signal::new()
                .with(rect(start, 2, 8.0, interval))
                .with(rect(3.0, 2, 8.0, interval));
            let mut trial = Trial::new(interval, phase, signal);
            trial.until(2.9);
            let context = format!("dt {interval} phase {phase} start {start}");
            assert_eq!(trial.taps(), [], "{context}");
            assert!(trial.detector.ready(), "{context}");
            trial.until(5.0);
            assert_eq!(trial.taps(), [Tap::Single], "{context}");
        }
    });
}

#[test]
fn two_spikes_before_a_baseline_exists_are_nothing() {
    each(|interval, phase| {
        let signal = Signal::new()
            .with(rect(0.1, 2, 8.0, interval))
            .with(rect(0.4, 2, 8.0, interval));
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(4.0);
        assert_eq!(trial.taps(), [], "dt {interval} phase {phase}");
    });
}

#[derive(Clone, Copy, Debug)]
enum Fault {
    Gap(u64),
    NotANumber,
    Infinite,
    NegativeInfinite,
    Repeated,
    Decreasing,
}

fn inject(trial: &mut Trial, fault: Fault) {
    match fault {
        Fault::Gap(ms) => trial.skip(ms),
        Fault::NotANumber => trial.feed([f64::NAN, 0.0, G]),
        Fault::Infinite => trial.feed([0.0, f64::INFINITY, G]),
        Fault::NegativeInfinite => trial.feed([0.0, 0.0, f64::NEG_INFINITY]),
        Fault::Repeated => {
            let ns = trial.time() - trial.step;
            trial.update_at(ns, [0.0, 0.0, G]);
        }
        Fault::Decreasing => {
            let ns = trial.time() - 2 * trial.step;
            trial.update_at(ns, [0.0, 0.0, G]);
        }
    }
}

#[test]
fn a_fault_discards_a_pending_group_and_the_detector_works_afterwards() {
    let faults = [
        Fault::Gap(250),
        Fault::Gap(400),
        Fault::Gap(2000),
        Fault::NotANumber,
        Fault::Infinite,
        Fault::NegativeInfinite,
        Fault::Repeated,
        Fault::Decreasing,
    ];
    each(|interval, phase| {
        for fault in faults {
            for first_taps in [1, 2] {
                let mut signal = Signal::new().with(rect(2.0, 2, 8.0, interval));
                if first_taps == 2 {
                    signal = signal.with(rect(2.3, 2, 8.0, interval));
                }
                let signal = signal.with(rect(7.0, 2, 8.0, interval));
                let mut trial = Trial::new(interval, phase, signal);
                trial.until(2.0 + 0.1 * first_taps as f64 + 0.3);
                inject(&mut trial, fault);
                trial.until(6.0);
                let context = format!("dt {interval} phase {phase} {fault:?} taps {first_taps}");
                assert_eq!(trial.taps(), [], "{context}");
                assert!(!trial.detector.moving(), "{context}");
                assert!(trial.detector.ready(), "{context}");
                trial.until(9.0);
                assert_eq!(trial.taps(), [Tap::Single], "{context}");
                assert!(trial.times()[0] >= 7.5, "{context}");
            }
        }
    });
}

#[test]
fn a_fault_makes_the_detector_not_ready_until_it_is_quiet_again() {
    each(|interval, phase| {
        for fault in [
            Fault::Gap(300),
            Fault::NotANumber,
            Fault::Infinite,
            Fault::Repeated,
            Fault::Decreasing,
        ] {
            let mut trial = Trial::new(interval, phase, Signal::new());
            trial.until(2.0);
            assert!(trial.detector.ready());
            inject(&mut trial, fault);
            trial.sample();
            let context = format!("dt {interval} phase {phase} {fault:?}");
            assert!(!trial.detector.ready(), "{context}");
            trial.until(4.0);
            assert!(trial.detector.ready(), "{context}");
        }
    });
}

#[test]
fn a_gap_up_to_the_limit_keeps_a_pending_group() {
    for phase in PHASES {
        let signal = Signal::new().with(rect(2.0, 2, 8.0, 10));
        for gap in [100, 150, 200] {
            let mut trial = Trial::new(10, phase, signal.clone());
            trial.until(2.25);
            trial.skip(gap);
            trial.until(4.0);
            assert_eq!(trial.taps(), [Tap::Single], "phase {phase} gap {gap}");
        }
        let mut trial = Trial::new(10, phase, signal.clone());
        trial.until(2.25);
        trial.skip(201);
        trial.until(4.0);
        assert_eq!(trial.taps(), [], "phase {phase} gap 201");
    }
}

#[test]
fn a_gap_during_a_spike_or_between_taps_is_no_tap() {
    each(|interval, phase| {
        let signal = Signal::new()
            .with(rect(2.0, 2, 8.0, interval))
            .with(rect(2.3, 2, 8.0, interval));
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(2.15);
        trial.skip(300);
        trial.until(5.0);
        assert_eq!(trial.taps(), [], "dt {interval} phase {phase}");
    });
}

#[test]
fn movement_is_cleared_by_a_decreasing_timestamp() {
    each(|interval, phase| {
        let signal = Signal::new().with(wave(2.0, 4.0, 2, 4.0, 20.0));
        let mut trial = Trial::new(interval, phase, signal);
        trial.until(3.0);
        assert!(trial.detector.moving(), "dt {interval} phase {phase}");
        inject(&mut trial, Fault::Decreasing);
        assert!(!trial.detector.moving(), "dt {interval} phase {phase}");
    });
}

#[test]
fn a_sample_at_the_clip_values_is_a_valid_tap() {
    each(|interval, phase| {
        for axis in 0..3 {
            for sign in [1.0, -1.0] {
                let signal = Signal::new()
                    .with(rect(2.0, axis, 40.0 * sign, interval))
                    .clipped();
                let mut trial = Trial::new(interval, phase, signal);
                trial.until(4.0);
                assert_eq!(
                    trial.taps(),
                    [Tap::Single],
                    "dt {interval} phase {phase} axis {axis} sign {sign}"
                );
            }
        }
    });
}

#[test]
fn a_tap_to_exactly_the_clip_values_is_valid() {
    for sign in [1.0, -1.0] {
        let mut detector = Detector::default();
        let mut taps = Vec::new();
        for k in 0..400u64 {
            let at = Duration::from_millis(k * 10);
            let spike = (200..202).contains(&k);
            let z = if spike { 20.0 * sign } else { G };
            let acceleration = if spike {
                [20.0 * sign, 0.0, z]
            } else {
                [0.0, 0.0, G]
            };
            taps.extend(detector.update(at, acceleration));
        }
        assert_eq!(taps, [Tap::Single], "{sign}");
    }
}

#[test]
fn the_same_input_gives_the_same_output() {
    let build = || {
        Signal::new()
            .with(rect(2.0, 2, 8.0, 10))
            .with(rect(2.3, 1, -7.0, 10))
            .with(wave(6.0, 8.0, 0, 4.0, 33.0))
            .with(rect(12.0, 2, 8.0, 10))
            .noisy(0.1)
    };
    let record = || {
        let mut trial = Trial::new(10, 0.37, build()).seeded(99);
        let mut states = Vec::new();
        trial.watch(20.0, |detector, _| {
            states.push((detector.ready(), detector.moving()))
        });
        (trial.log, states)
    };
    let (log_a, states_a) = record();
    let (log_b, states_b) = record();
    assert_eq!(log_a, log_b);
    assert_eq!(states_a, states_b);
    assert!(!log_a.is_empty());
}

#[test]
fn the_detector_is_not_ready_at_the_start_and_ready_after_a_quiet_half_second() {
    each(|interval, phase| {
        let mut trial = Trial::new(interval, phase, Signal::new());
        assert!(!trial.detector.ready());
        assert!(!trial.detector.moving());
        let mut ready = None;
        trial.watch(2.0, |detector, t| {
            if detector.ready() {
                ready.get_or_insert(t);
            }
        });
        let ready = ready.unwrap();
        let context = format!("dt {interval} phase {phase}: {ready}");
        assert!(ready >= 0.5, "{context}");
        assert!(
            ready <= 0.5 + 2.0 * interval as f64 / 1000.0 + 0.001,
            "{context}"
        );
    });
}

#[test]
fn extreme_timestamps_do_not_panic() {
    let mut detector = Detector::default();
    assert_eq!(detector.update(Duration::MAX, [0.0, 0.0, G]), None);
    assert_eq!(detector.update(Duration::MAX, [0.0, 0.0, G]), None);
    assert_eq!(detector.update(Duration::ZERO, [0.0, 0.0, G]), None);
    assert_eq!(detector.update(Duration::MAX, [0.0, 0.0, G]), None);
    assert!(!detector.ready());
    assert!(!detector.moving());
    let mut detector = Detector::default();
    for k in 0..300u64 {
        let at = Duration::MAX - Duration::from_millis(3000 - k * 10);
        detector.update(at, [0.0, 0.0, G]);
    }
    assert!(detector.ready());
    for k in 0..10u64 {
        let at = Duration::MAX - Duration::from_millis(100 - k * 10);
        let spike = k < 2;
        let z = if spike { G + 8.0 } else { G };
        detector.update(at, [0.0, 0.0, z]);
    }
    detector.update(Duration::MAX, [0.0, 0.0, G]);
    detector.update(Duration::MAX, [30.0, 0.0, G]);
    let _ = (detector.ready(), detector.moving());
}

#[test]
fn a_complete_tap_near_the_largest_timestamp_works() {
    for interval in INTERVALS {
        let signal = Signal::new().with(rect(1.0, 2, 8.0, interval));
        let base = Duration::MAX - Duration::from_secs(5);
        let mut trial = Trial::new(interval, 0.0, signal).based(base);
        trial.until(4.9);
        assert_eq!(trial.taps(), [Tap::Single], "dt {interval}");
        let mut trial = Trial::new(interval, 0.5, Signal::new()).based(base);
        trial.until(4.9);
        assert!(trial.detector.ready());
        assert!(!trial.detector.moving());
    }
}

#[test]
fn movement_near_the_largest_timestamp_does_not_overflow() {
    let signal = Signal::new().with(wave(1.0, 3.0, 2, 4.0, 20.0));
    let base = Duration::MAX - Duration::from_secs(5);
    let mut trial = Trial::new(10, 0.0, signal).based(base);
    trial.until(4.9);
    assert!(trial.detector.moving());
    assert_eq!(trial.taps(), []);
}

#[test]
fn the_default_configuration_is_valid() {
    assert!(Detector::new(Config::default()).is_ok());
    let default = Config::default();
    assert_eq!(default.threshold, 2.5);
    assert!(default.release < default.threshold);
}

fn refused(config: Config) -> bool {
    matches!(Detector::new(config), Err(Error::Invalid(..)))
}

#[test]
fn invalid_configurations_are_refused() {
    let base = Config::default();
    for value in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(
            refused(Config {
                threshold: value,
                ..base
            }),
            "threshold {value}"
        );
        assert!(
            refused(Config {
                release: value,
                ..base
            }),
            "release {value}"
        );
        assert!(
            refused(Config {
                jerk: value,
                ..base
            }),
            "jerk {value}"
        );
        assert!(
            refused(Config {
                quiet_step: value,
                ..base
            }),
            "quiet_step {value}"
        );
    }
    assert!(refused(Config {
        release: base.threshold,
        ..base
    }));
    assert!(refused(Config {
        release: 3.0,
        ..base
    }));
    assert!(refused(Config {
        max_pulse: Duration::ZERO,
        ..base
    }));
    assert!(refused(Config {
        max_gap: Duration::ZERO,
        ..base
    }));
    assert!(refused(Config {
        baseline: Duration::ZERO,
        ..base
    }));
    assert!(refused(Config {
        double_window: base.max_pulse + base.refractory,
        ..base
    }));
    assert!(refused(Config {
        double_window: Duration::from_millis(100),
        ..base
    }));
    assert!(refused(Config {
        max_pulse: Duration::MAX,
        ..base
    }));
}

#[test]
fn valid_variations_are_accepted_and_work() {
    let base = Config::default();
    let wider = Config {
        double_window: base.max_pulse + base.refractory + Duration::from_nanos(1),
        ..base
    };
    assert!(Detector::new(wider).is_ok());
    let sensitive = Config {
        threshold: 1.5,
        release: 0.5,
        ..base
    };
    let mut trial = Trial::with(
        Detector::new(sensitive).unwrap(),
        10,
        0.0,
        Signal::new().with(rect(2.0, 2, 2.0, 10)),
    );
    trial.until(4.0);
    assert_eq!(trial.taps(), [Tap::Single]);
    let mut trial = Trial::with(
        Detector::default(),
        10,
        0.0,
        Signal::new().with(rect(2.0, 2, 2.0, 10)),
    );
    trial.until(4.0);
    assert_eq!(trial.taps(), []);
    let hold = Config {
        movement_hold: Duration::from_secs(1),
        ..base
    };
    let mut trial = Trial::with(
        Detector::new(hold).unwrap(),
        10,
        0.0,
        Signal::new().with(wave(2.0, 3.0, 2, 4.0, 20.0)),
    );
    trial.until(3.5);
    assert!(trial.detector.moving());
    trial.until(4.2);
    assert!(!trial.detector.moving());
}

#[test]
fn tap_names() {
    assert_eq!(Tap::Single.name(), "single");
    assert_eq!(Tap::Double.name(), "double");
    assert_eq!(Tap::ALL, [Tap::Single, Tap::Double]);
}
