mod common;

use common::*;
use opendot_speaker_dsp::{Engine, Rate, Start, Tuning, decibels};
use std::{f64::consts::TAU, time::Instant};

const QUIET: f64 = 0.01;

fn expected_high_pass(rate: Rate, hz: f64) -> f64 {
    let warp = |hz: f64| (std::f64::consts::PI * hz / rate.hz()).tan();
    let ratio = warp(100.0) / warp(hz);
    -10.0 * (1.0 + ratio.powi(8)).log10()
}

fn impulse(tuning: Tuning, start: Start) -> (Vec<f64>, usize) {
    let mut engine = cool(tuning, -12, start, Instant::now());
    let latency = engine.latency_frames();
    let scale = full_scale(&engine) * QUIET * f64::from(start.percent) / 100.0;
    let mut input = vec![0.0; 96_000];
    input[0] = QUIET as f32;
    let output = mono(&mut engine, Instant::now(), &input);
    let output = output.iter().map(|x| f64::from(*x) / scale).collect();
    (output, latency)
}

fn gain(rate: Rate, hz: f64, impulse: &[f64]) -> f64 {
    let step = TAU * hz / rate.hz();
    let (mut re, mut im) = (0.0, 0.0);
    for (n, x) in impulse.iter().enumerate() {
        let (sin, cos) = (step * n as f64).sin_cos();
        re += x * cos;
        im += x * sin;
    }
    decibels(re.hypot(im))
}

#[test]
fn impulse_response_is_the_fourth_order_high_pass() {
    for rate in Rate::ALL {
        for tuning in [flat_profile(rate), unprofiled(rate)] {
            let (response, latency) = impulse(tuning, LOUD);
            assert!(response[..latency].iter().all(|x| *x == 0.0));
            assert!(response[latency] != 0.0);
            for hz in [
                20.0, 30.0, 50.0, 70.0, 100.0, 141.0, 200.0, 1_000.0, 5_000.0, 15_000.0,
            ] {
                let (gain, expected) = (gain(rate, hz, &response), expected_high_pass(rate, hz));
                assert!((gain - expected).abs() < 0.02, "{hz} {gain} {expected}");
            }
            assert!(gain(rate, 50.0, &response) < -24.0);
            assert!(gain(rate, 20.0, &response) < -55.0);
        }
    }
}

#[test]
fn direct_current_is_removed() {
    for rate in Rate::ALL {
        let mut engine = cool(flat_profile(rate), -12, LOUD, Instant::now());
        let output = mono(&mut engine, Instant::now(), &vec![1.0; 96_000]);
        assert!(output[48_000..].iter().all(|x| x.abs() < 1e-7));
    }
}

#[test]
fn measured_filters_are_the_planned_ones_and_never_boost() {
    let lines = "step 30\npeak 400 -6 1.2\nstep 100\nlow-shelf 200 -5 0.7\npeak 900 -8.5 2\nhigh-shelf 6000 -4 0.6\n";
    for rate in Rate::ALL {
        for percent in [30, 100] {
            let tuning = || Tuning::load(Ok(sealed(lines)), rate);
            let start = Start { percent, ..LOUD };
            let (response, _) = impulse(tuning(), start);
            for hz in [150.0, 250.0, 400.0, 900.0, 2_000.0, 6_000.0, 12_000.0] {
                let planned = tuning().decibels(percent, hz);
                let gain = gain(rate, hz, &response);
                assert!(planned <= 1e-9);
                assert!((gain - planned - expected_high_pass(rate, hz)).abs() < 0.02);
            }
        }
    }
}

#[test]
fn every_filter_of_a_long_step_is_heard() {
    let centres = [
        150.0, 230.0, 350.0, 520.0, 800.0, 1_200.0, 1_800.0, 2_700.0, 4_100.0, 6_200.0, 9_300.0,
    ];
    let rate = Rate::Hz48000;
    for count in 1..=centres.len() {
        let mut lines = String::from("step 100\n");
        for (index, hz) in centres[..count].iter().enumerate() {
            lines += &format!("peak {hz} -{} 4\n", 1 + index % 3);
        }
        let tuning = || Tuning::load(Ok(sealed(&lines)), rate);
        assert!(tuning().outcome().is_ok());
        let (response, _) = impulse(tuning(), LOUD);
        for hz in centres {
            let planned = tuning().decibels(100, hz) + expected_high_pass(rate, hz);
            let gain = gain(rate, hz, &response);
            assert!(
                (gain - planned).abs() < 0.02,
                "{count} {hz} {gain} {planned}"
            );
        }
    }
}

#[test]
fn bypass_leaves_out_only_the_equaliser() {
    let rate = Rate::Hz96000;
    let lines = "limit high -20\nstep 100\npeak 1000 -20 0.5\n";
    let tuning = || Tuning::load(Ok(sealed(lines)), rate);
    let bypass = Start {
        bypass: true,
        ..LOUD
    };
    let (response, _) = impulse(tuning(), bypass);
    for hz in [30.0, 50.0, 100.0, 1_000.0, 10_000.0] {
        assert!((gain(rate, hz, &response) - expected_high_pass(rate, hz)).abs() < 0.02);
    }
    let now = Instant::now();
    let mut engine = cool(tuning(), -12, bypass, now);
    let scale = full_scale(&engine);
    let output = mono(&mut engine, now, &sine(rate, 16_000.0, 1.0, 96_000));
    let level = decibels(magnitude(rate, 16_000.0, &output[48_000..]) / scale);
    assert!(level < -19.0, "{level}");
    let mut engine = cool(tuning(), -12, bypass, now);
    let output = mono(&mut engine, now, &sine(rate, 1_000.0, 1.0, 576_000));
    let level = decibels(root_mean_square(&output[480_000..]) / scale);
    assert!(level < -14.0, "{level}");
}

#[test]
fn no_profile_volume_or_step_makes_a_steady_tone_louder_than_flat() {
    let rate = Rate::Hz48000;
    let mut dice = Dice(0x51ab_90fe_1177_0321);
    let now = Instant::now();
    let tones = [
        60.0, 110.0, 160.0, 230.0, 330.0, 700.0, 1_000.0, 2_500.0, 4_000.0, 9_000.0,
    ];
    let levels = [1.0, 0.3, 0.1];
    let settled = 240_000;
    let loudness = |mut engine: Engine, hz: f64, level: f64| {
        let output = mono(&mut engine, now, &sine(rate, hz, level, settled + 9_600));
        magnitude(rate, hz, &output[settled..])
    };
    let flat: Vec<Vec<f64>> = levels
        .iter()
        .map(|level| {
            tones
                .iter()
                .map(|hz| loudness(cool(flat_profile(rate), -12, LOUD, now), *hz, *level))
                .collect()
        })
        .collect();
    let mut accepted = 0;
    for _ in 0..80 {
        let bytes = random_profile(&mut dice, 5);
        if Tuning::load(Ok(bytes.clone()), rate).outcome().is_err() {
            continue;
        }
        accepted += 1;
        for _ in 0..8 {
            let (tone, level) = (dice.below(tones.len()), dice.below(levels.len()));
            let start = Start {
                percent: 1 + dice.below(100) as u8,
                muted: false,
                bypass: dice.below(4) == 0,
            };
            let mut engine = cool(Tuning::load(Ok(bytes.clone()), rate), -12, start, now);
            engine.set_level(100, false);
            let loud = loudness(engine, tones[tone], levels[level]);
            let over = decibels(loud / flat[level][tone]);
            assert!(over < 0.05, "{} {} {over}", tones[tone], levels[level]);
        }
    }
    assert!(accepted >= 25, "{accepted}");
}
