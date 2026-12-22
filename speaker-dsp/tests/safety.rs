mod common;

use common::*;
use opendot_speaker_dsp::{
    Engine, Fault, Layout, Limit, Rate, Refusal, STALE_AFTER, Sample, Start, Tuning, amplitude,
    decibels,
};
use std::time::{Duration, Instant};

fn attacks(rate: Rate) -> Vec<(&'static str, Vec<f32>)> {
    let frames = rate.hz() as usize;
    let square = |hz: f64| -> Vec<f32> {
        let half = (rate.hz() / hz / 2.0) as usize;
        (0..frames)
            .map(|n| {
                if (n / half).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                }
            })
            .collect()
    };
    let mut dice = Dice(0xdead_beef_cafe_f00d);
    let mut bits = Dice(0x0123_4567_89ab_cdef);
    let mut every = |values: &[f32]| -> Vec<f32> {
        (0..frames)
            .map(|_| values[dice.below(values.len())])
            .collect()
    };
    let mut impulse = vec![0.0; frames];
    impulse[frames / 2] = 1.0;
    let mut sweep = Vec::with_capacity(frames);
    let mut phase = 0.0_f64;
    for n in 0..frames {
        phase += 20.0 * (rate.hz() / 40.0).powf(n as f64 / frames as f64) / rate.hz();
        sweep.push((phase * std::f64::consts::TAU).sin() as f32);
    }
    vec![
        ("square 120 Hz", square(120.0)),
        ("square 997 Hz", square(997.0)),
        ("square 8 kHz", square(8_000.0)),
        ("sine 100 Hz", sine(rate, 100.0, 1.0, frames)),
        ("sine 1 kHz", sine(rate, 1_000.0, 1.0, frames)),
        ("sweep", sweep),
        ("impulse", impulse),
        ("positive direct current", vec![1.0; frames]),
        ("negative direct current", vec![-1.0; frames]),
        ("signs", every(&[1.0, -1.0])),
        ("not a number", vec![f32::NAN; frames]),
        ("infinity", vec![f32::INFINITY; frames]),
        ("negative infinity", vec![f32::NEG_INFINITY; frames]),
        ("largest", every(&[f32::MAX, f32::MIN])),
        (
            "subnormal",
            every(&[f32::from_bits(1), -f32::from_bits(1), 1e-40]),
        ),
        (
            "mixed",
            every(&[
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                1.0,
                -1.0,
                0.0,
                1e-40,
                7.0,
            ]),
        ),
        (
            "random bits",
            (0..frames)
                .map(|_| f32::from_bits(bits.next() as u32))
                .collect(),
        ),
    ]
}

fn sources() -> Vec<Result<Vec<u8>, Refusal>> {
    let steep =
        "step 100\npeak 100 -24 10\npeak 200 0 10\nlow-shelf 300 -12 0.7071\npeak 20000 -20 10\n";
    let wide = "step 100\nlow-shelf 20000 -24 0.1\n";
    vec![
        Err(Refusal::Missing),
        Ok(sealed("step 100\n")),
        Ok(sealed(steep)),
        Ok(sealed(wide)),
    ]
}

#[test]
fn no_attack_passes_the_ceiling_or_makes_a_broken_sample() {
    for rate in Rate::ALL {
        for (name, input) in attacks(rate) {
            let mut highest: f64 = 0.0;
            let mut strongest: f64 = 0.0;
            for source in sources() {
                for bypass in [false, true] {
                    let start = Start { bypass, ..LOUD };
                    let now = Instant::now();
                    let tuning = Tuning::load(source.clone(), rate);
                    assert_eq!(tuning.outcome().is_ok(), source.is_ok());
                    let mut engine = cool(tuning, -12, start, now);
                    let limit = full_scale(&engine);
                    let output = mono(&mut engine, now, &input);
                    for sample in &output {
                        assert!(sample.is_finite(), "{name}");
                        assert!(f64::from(sample.abs()) <= limit, "{name} {sample}");
                        highest = highest.max(f64::from(sample.abs()) / limit);
                    }
                    let level = root_mean_square(&output[output.len() / 2..]) / limit;
                    strongest = strongest.max(level);
                }
            }
            println!(
                "{} Hz | {name} | {:.2} | {:.2}",
                rate.hz(),
                decibels(highest),
                decibels(strongest)
            );
            assert!(highest <= amplitude(-3.0) + 1e-6, "{name} {highest}");
            if input.iter().all(|x| !x.is_finite()) {
                assert_eq!(highest, 0.0, "{name}");
            }
        }
    }
}

#[test]
fn every_ceiling_holds_for_both_signs_and_every_sample_type() {
    for db in -60..=-12 {
        let ceiling = ceiling(db);
        let limit = 32_767 * (65_536.0 * 10_f64.powf(f64::from(db) / 20.0)) as i64 / 65_536;
        assert_eq!(i64::from(ceiling.limit()), limit);
        for value in [
            1.0,
            -1.0,
            1e9,
            -1e9,
            0.999,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let integer = i16::write(value, ceiling);
            assert!(ceiling.holds(&[integer]));
            assert_eq!(<[u8; 2]>::write(value, ceiling), integer.to_le_bytes());
            let float = f32::write(value, ceiling);
            assert!(f64::from(float.abs()) * 32_768.0 <= limit as f64);
        }
        assert_eq!(i16::write(1.0, ceiling), ceiling.limit());
        assert_eq!(i16::write(-1.0, ceiling), -ceiling.limit());
        let above = ceiling.limit() + 1;
        assert!(!ceiling.holds(&[0, above]));
        assert!(!ceiling.holds(&[-above, 0]));
        assert!(!ceiling.holds(&[i16::MIN]));
    }
}

#[test]
fn integer_output_holds_at_every_volume() {
    let rate = Rate::Hz96000;
    let mut dice = Dice(0x1111_2222_3333_4444);
    for db in [-12, -20, -31, -60] {
        let now = Instant::now();
        let mut engine = cool(flat_profile(rate), db, LOUD, now);
        for _ in 0..400 {
            engine.set_level(dice.below(256) as u8, dice.below(9) == 0);
            let mut pcm: Vec<i16> = (0..2 * dice.below(900))
                .map(|_| {
                    if dice.below(2) == 0 {
                        i16::MIN
                    } else {
                        i16::MAX
                    }
                })
                .collect();
            assert_eq!(engine.process(&mut pcm, Layout::Stereo, now), Ok(()));
            assert!(engine.ceiling().holds(&pcm));
            assert!(pcm.as_chunks::<2>().0.iter().all(|[l, r]| l == r));
        }
    }
}

#[test]
fn a_refused_profile_is_flat_and_quiet() {
    for rate in Rate::ALL {
        for requested in [-12, -30, -31, -40] {
            let engine = Engine::new(unprofiled(rate), ceiling(requested));
            assert_eq!(engine.ceiling(), ceiling(requested.min(-31)));
            let engine = Engine::new(flat_profile(rate), ceiling(requested));
            assert_eq!(engine.ceiling(), ceiling(requested));
        }
    }
}

#[test]
fn average_power_is_bounded_through_restarts() {
    let rate = Rate::Hz96000;
    let mut now = Instant::now();
    let mut engine = cool(flat_profile(rate), -12, LOUD, now);
    let scale = full_scale(&engine);
    let half = 48_usize;
    let square: Vec<f32> = (0..9_600)
        .map(|n| {
            if (n / half).is_multiple_of(2) {
                1.0
            } else {
                -1.0
            }
        })
        .collect();
    let mut played = Vec::new();
    for _ in 0..100 {
        played.extend(mono(&mut engine, now, &square));
        now += Duration::from_millis(100);
    }
    for _ in 0..50 {
        engine.begin(LOUD, now);
        played.extend(mono(&mut engine, now, &square));
        now += Duration::from_millis(100);
    }
    for second in played.as_chunks::<96_000>().0.iter().skip(5) {
        let level = decibels(root_mean_square(second) / scale);
        assert!((-16.5..-14.9).contains(&level), "{level}");
    }
    let first = decibels(root_mean_square(&played[..96_000]) / scale);
    assert!(first < -9.0, "{first}");
}

#[test]
fn lowered_limits_lower_the_sound() {
    let rate = Rate::Hz96000;
    let now = Instant::now();
    for (limit, hz, highest) in [
        (Limit::Low, 130.0, -20.0),
        (Limit::LowMid, 500.0, -16.3),
        (Limit::HighMid, 2_000.0, -16.3),
        (Limit::High, 16_000.0, -28.7),
        (Limit::Full, 1_000.0, -29.9),
        (Limit::Average, 1_000.0, -26.9),
    ] {
        let lines = format!("limit {} -30\nstep 100\n", limit.name());
        let tuning = Tuning::load(Ok(sealed(&lines)), rate);
        assert!(tuning.outcome().is_ok());
        let mut engine = cool(tuning, -12, LOUD, now);
        let scale = full_scale(&engine);
        let input = sine(rate, hz, 1.0, 480_000);
        let output = mono(&mut engine, now, &input);
        let level = decibels(magnitude(rate, hz, &output[432_000..]) / scale);
        assert!(level < highest, "{limit:?} {level}");
    }
}

#[test]
fn default_limits_hold_for_steady_tones() {
    let rate = Rate::Hz96000;
    let now = Instant::now();
    for (hz, highest) in [
        (130.0, -7.0),
        (500.0, -4.1),
        (2_000.0, -4.1),
        (12_000.0, -5.7),
    ] {
        let mut engine = cool(flat_profile(rate), -12, LOUD, now);
        let scale = full_scale(&engine);
        let output = mono(&mut engine, now, &sine(rate, hz, 1.0, 9_600));
        let peak = output[4_800..]
            .iter()
            .fold(0.0_f32, |peak, x| peak.max(x.abs()));
        let level = decibels(f64::from(peak) / scale);
        assert!(level < highest, "{hz} {level}");
    }
}

#[test]
fn heat_lowers_the_sound_and_silence_about_it_is_the_hottest() {
    let rate = Rate::Hz96000;
    let now = Instant::now();
    let level = |temperature: Option<Option<f64>>, later: Duration| {
        let mut engine = Engine::new(flat_profile(rate), ceiling(-12));
        if let Some(celsius) = temperature {
            engine.set_temperature(celsius, now);
        }
        engine.begin(LOUD, now + later);
        let scale = full_scale(&engine);
        let output = mono(&mut engine, now + later, &sine(rate, 1_000.0, 0.01, 9_600));
        decibels(magnitude(rate, 1_000.0, &output[1_000..]) / scale) + 40.0
    };
    for (temperature, later, expected) in [
        (Some(Some(25.0)), Duration::ZERO, 0.0),
        (Some(Some(55.0)), Duration::ZERO, -3.0),
        (Some(Some(65.0)), Duration::ZERO, -6.0),
        (Some(Some(70.0)), Duration::ZERO, -12.0),
        (Some(Some(f64::NAN)), Duration::ZERO, -12.0),
        (Some(Some(-60.0)), Duration::ZERO, -12.0),
        (Some(Some(126.0)), Duration::ZERO, -12.0),
        (Some(None), Duration::ZERO, -12.0),
        (None, Duration::ZERO, -12.0),
        (Some(Some(25.0)), STALE_AFTER, 0.0),
        (
            Some(Some(25.0)),
            STALE_AFTER + Duration::from_secs(1),
            -12.0,
        ),
        (Some(Some(25.0)), Duration::from_secs(3_600), -12.0),
    ] {
        let level = level(temperature, later);
        assert!((level - expected).abs() < 0.05, "{temperature:?} {level}");
    }
    let tone = sine(rate, 1_000.0, 0.01, 4_800);
    let mut unknown = Engine::new(flat_profile(rate), ceiling(-12));
    unknown.begin(LOUD, now);
    let quiet = mono(&mut unknown, now, &tone);
    let normal = mono(&mut cool(flat_profile(rate), -12, LOUD, now), now, &tone);
    for (quiet, normal) in quiet.iter().zip(&normal) {
        assert!((f64::from(*quiet) - f64::from(*normal) * amplitude(-12.0)).abs() < 1e-9);
    }
}

#[test]
fn drained_sound_is_whole_and_nothing_reaches_the_next_stream() {
    for rate in Rate::ALL {
        let now = Instant::now();
        let mut engine = cool(flat_profile(rate), -12, LOUD, now);
        let mut input = vec![0.0; 1_000];
        input[999] = 1.0;
        let output = mono(&mut engine, now, &input);
        assert!(output.iter().all(|x| *x == 0.0));
        let latency = engine.latency_frames();
        let silence = vec![0.0; engine.tail_frames()];
        let tail = mono(&mut engine, now, &silence);
        assert!(tail[..latency - 1].iter().all(|x| *x == 0.0));
        assert!(tail[latency - 1] > 0.0);
        let ringing = Tuning::load(Ok(sealed("step 100\npeak 250 -12 10\n")), rate);
        assert!(ringing.outcome().is_ok());
        let mut engine = cool(ringing, -12, LOUD, now);
        mono(&mut engine, now, &input);
        engine.begin(LOUD, now);
        let next = mono(&mut engine, now, &vec![0.0; 5_000]);
        assert!(next.iter().all(|x| *x == 0.0));
    }
}

#[test]
fn volume_zero_and_mute_are_exact_silence_even_for_delayed_sound() {
    let rate = Rate::Hz96000;
    let lines = "step 100\npeak 20 -12 10\npeak 30 -12 10\n";
    let gate = 480;
    for (percent, muted) in [(0, false), (100, true)] {
        let now = Instant::now();
        let tuning = Tuning::load(Ok(sealed(lines)), rate);
        assert!(tuning.outcome().is_ok());
        let mut engine = cool(tuning, -12, LOUD, now);
        let loud = sine(rate, 300.0, 1.0, 9_600);
        assert!(mono(&mut engine, now, &loud).iter().any(|x| *x != 0.0));
        engine.set_level(percent, muted);
        let output = mono(&mut engine, now, &loud);
        assert!(output[..gate - 1].iter().any(|x| *x != 0.0));
        assert!(output[gate..].iter().all(|x| *x == 0.0));
        engine.set_level(100, false);
        assert!(mono(&mut engine, now, &loud).iter().any(|x| *x != 0.0));
    }
}

#[test]
fn a_lowered_volume_reaches_its_level_and_stays_there() {
    let rate = Rate::Hz48000;
    let now = Instant::now();
    let quiet = sine(rate, 1_000.0, 0.01, 9_600);
    let mut engine = cool(flat_profile(rate), -12, LOUD, now);
    let before = magnitude(rate, 1_000.0, &mono(&mut engine, now, &quiet)[4_800..]);
    engine.set_level(10, false);
    for _ in 0..3 {
        let output = mono(&mut engine, now, &quiet);
        let after = magnitude(rate, 1_000.0, &output[4_800..]);
        let change = 20.0 * (after / before).log10();
        assert!((change + 20.0).abs() < 0.05, "{change}");
    }
}

#[test]
fn an_engine_that_was_not_started_is_silent() {
    let now = Instant::now();
    let mut engine = Engine::new(flat_profile(Rate::Hz48000), ceiling(-12));
    let mut pcm = [1_000_i16; 64];
    let result = engine.process(&mut pcm, Layout::Mono, now);
    assert_eq!(result, Err(Fault::NotStarted));
    assert_eq!(pcm, [0; 64]);
}

#[test]
fn half_a_frame_is_refused_in_silence() {
    let now = Instant::now();
    let mut engine = cool(flat_profile(Rate::Hz48000), -12, LOUD, now);
    let mut pcm = [1_000_i16; 63];
    let result = engine.process(&mut pcm, Layout::Stereo, now);
    assert_eq!(result, Err(Fault::Partial));
    assert_eq!(pcm, [0; 63]);
    assert_eq!(engine.process::<i16>(&mut [], Layout::Stereo, now), Ok(()));
}

#[test]
fn silence_after_loud_sound_becomes_exact_silence() {
    let now = Instant::now();
    for rate in Rate::ALL {
        for tuning in [flat_profile(rate), unprofiled(rate)] {
            let mut engine = cool(tuning, -12, LOUD, now);
            mono(&mut engine, now, &sine(rate, 150.0, 1.0, 48_000));
            mono(&mut engine, now, &vec![0.0; 192_000]);
            let rest = mono(&mut engine, now, &vec![0.0; 9_600]);
            assert!(rest.iter().all(|x| *x == 0.0));
        }
    }
}

#[test]
fn a_long_ring_ends_in_exact_silence() {
    let now = Instant::now();
    let rate = Rate::Hz96000;
    let tuning = Tuning::load(Ok(sealed("step 100\npeak 20 -12 10\n")), rate);
    assert!(tuning.outcome().is_ok());
    let mut engine = cool(tuning, -12, LOUD, now);
    mono(&mut engine, now, &sine(rate, 20.0, 1.0, 96_000));
    mono(&mut engine, now, &vec![0.0; 600_000]);
    let rest = mono(&mut engine, now, &vec![0.0; 9_600]);
    assert!(rest.iter().all(|x| *x == 0.0));
}

#[test]
fn stereo_plays_the_mean_of_both_channels_on_both() {
    let now = Instant::now();
    let rate = Rate::Hz96000;
    let tone = sine(rate, 1_000.0, 0.02, 4_800);
    let half: Vec<f32> = tone.iter().map(|x| x / 2.0).collect();
    let expected = mono(&mut cool(flat_profile(rate), -12, LOUD, now), now, &half);
    for (left, right, share) in [(1.0, 0.0, 1.0), (0.0, 1.0, 1.0), (1.0, -1.0, 0.0)] {
        let mut engine = cool(flat_profile(rate), -12, LOUD, now);
        let mut pcm: Vec<f32> = tone.iter().flat_map(|x| [x * left, x * right]).collect();
        assert_eq!(engine.process(&mut pcm, Layout::Stereo, now), Ok(()));
        for ([l, r], x) in pcm.as_chunks::<2>().0.iter().zip(&expected) {
            assert_eq!(l, r);
            assert!((l - x * share).abs() < 1e-9);
        }
    }
}

#[test]
fn any_split_into_buffers_gives_the_same_sound() {
    let now = Instant::now();
    let rate = Rate::Hz96000;
    let mut dice = Dice(0x7777_1234_9999_abcd);
    let input: Vec<f32> = (0..40_000)
        .map(|_| dice.between(-1.0, 1.0) as f32)
        .collect();
    let mut whole = cool(flat_profile(rate), -12, LOUD, now);
    let whole = mono(&mut whole, now, &input);
    let mut parts = cool(flat_profile(rate), -12, LOUD, now);
    let mut output = Vec::new();
    let mut rest = &input[..];
    while !rest.is_empty() {
        let (part, more) = rest.split_at(dice.below(1_500).min(rest.len()));
        output.extend(mono(&mut parts, now, part));
        rest = more;
    }
    for (one, other) in whole.iter().zip(&output) {
        assert!((one - other).abs() < 1e-7);
    }
}

fn loud_square(rate: Rate, frames: usize) -> Vec<f32> {
    let half = (rate.hz() / 2_000.0) as usize;
    (0..frames)
        .map(|n| {
            if (n / half).is_multiple_of(2) {
                1.0
            } else {
                -1.0
            }
        })
        .collect()
}

fn power(samples: &[f32], engine: &Engine) -> f64 {
    decibels(root_mean_square(samples) / full_scale(engine))
}

#[test]
fn dropped_silence_does_not_count_as_rest() {
    let rate = Rate::Hz96000;
    let square = loud_square(rate, 19_200);
    for ahead in [0, 9_600, 48_000, 192_000] {
        let mut now = Instant::now();
        let mut engine = cool(flat_profile(rate), -12, LOUD, now);
        let mut played = Vec::new();
        for _ in 0..60 {
            engine.begin(LOUD, now);
            played.extend(mono(&mut engine, now, &square));
            mono(&mut engine, now, &vec![0.0; ahead]);
            now += Duration::from_millis(200);
        }
        let level = power(&played[played.len() / 2..], &engine);
        assert!(level < -14.9, "{ahead} {level}");
    }
}

#[test]
fn only_real_pauses_give_power_back() {
    let rate = Rate::Hz96000;
    let square = loud_square(rate, 19_200);
    let after = |pause: f64, begins: usize| {
        let mut now = Instant::now();
        let mut engine = cool(flat_profile(rate), -12, LOUD, now);
        mono(&mut engine, now, &loud_square(rate, 960_000));
        now += Duration::from_secs(10) + Duration::from_secs_f64(pause);
        for _ in 0..begins {
            engine.begin(LOUD, now);
        }
        let output = mono(&mut engine, now, &square);
        power(&output[1_000..2_000], &engine)
    };
    let none = after(0.0, 1);
    for (pause, back) in [(0.1, 0.43), (0.5, 2.17), (1.0, 4.34)] {
        let one = after(pause, 1);
        assert!((one - none - back).abs() < 0.35, "{pause} {}", one - none);
        assert!((after(pause, 3) - one).abs() < 1e-6, "{pause}");
    }
}

#[test]
fn blocks_written_ahead_are_one_stretch_of_sound() {
    let rate = Rate::Hz96000;
    let start = Instant::now();
    let square = loud_square(rate, 9_600);
    let mut engine = cool(flat_profile(rate), -12, LOUD, start);
    for _ in 0..50 {
        mono(&mut engine, start, &square);
    }
    engine.begin(LOUD, start + Duration::from_secs(5));
    let output = mono(&mut engine, start + Duration::from_secs(5), &square);
    let level = power(&output[1_000..], &engine);
    assert!(level < -14.0, "{level}");
}

#[test]
fn the_average_is_taken_over_one_second() {
    let rate = Rate::Hz96000;
    let now = Instant::now();
    let mut engine = cool(flat_profile(rate), -12, LOUD, now);
    let output = mono(&mut engine, now, &sine(rate, 1_000.0, 0.3, 192_000));
    let steady = amplitude(-15.0).powi(2);
    let onset = -(1.0 - steady / 0.045).ln();
    let reached = output
        .as_chunks::<960>()
        .0
        .iter()
        .enumerate()
        .position(|(n, part)| n > 10 && power(part, &engine) < decibels(0.045_f64.sqrt()) - 0.05)
        .unwrap() as f64
        / 100.0;
    assert!((reached - onset).abs() < 0.08, "{reached} {onset}");
}

#[test]
fn heat_cuts_loud_sound_by_its_whole_step_and_acts_during_a_stream() {
    let rate = Rate::Hz96000;
    let start = Instant::now();
    let square = loud_square(rate, 9_600);
    let mut engine = cool(flat_profile(rate), -12, LOUD, start);
    let mut now = start;
    let mut settle = |engine: &mut Engine, blocks: usize| {
        let mut last = 0.0;
        for _ in 0..blocks {
            last = power(&mono(engine, now, &square), engine);
            now += Duration::from_millis(100);
        }
        (last, now)
    };
    let (level, at) = settle(&mut engine, 100);
    assert!((level + 15.0).abs() < 0.1, "{level}");
    engine.set_temperature(Some(71.0), at);
    let (level, at) = settle(&mut engine, 2);
    assert!((level + 27.0).abs() < 0.1, "{level}");
    engine.set_temperature(Some(25.0), at);
    let (level, _) = settle(&mut engine, 50);
    assert!((level + 15.0).abs() < 0.1, "{level}");
    let (level, _) = settle(&mut engine, 560);
    assert!((level + 27.0).abs() < 0.1, "{level}");
}

#[test]
fn a_volume_above_one_hundred_is_one_hundred() {
    let rate = Rate::Hz96000;
    let now = Instant::now();
    let tone = sine(rate, 1_000.0, 0.02, 9_600);
    let full = mono(&mut cool(flat_profile(rate), -12, LOUD, now), now, &tone);
    let above = Start {
        percent: 255,
        ..LOUD
    };
    let mut begun = cool(flat_profile(rate), -12, above, now);
    assert_eq!(mono(&mut begun, now, &tone), full);
    let mut set = cool(flat_profile(rate), -12, LOUD, now);
    set.set_level(255, false);
    assert_eq!(mono(&mut set, now, &tone), full);
}

#[test]
fn bytes_are_processed_like_samples_and_half_a_sample_is_refused() {
    let rate = Rate::Hz96000;
    let now = Instant::now();
    let mut samples: Vec<i16> = (0..9_600)
        .map(|n| (n * 7_919 % 60_000 - 30_000) as i16)
        .collect();
    let mut bytes: Vec<u8> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
    let mut one = cool(flat_profile(rate), -12, LOUD, now);
    let mut other = cool(flat_profile(rate), -12, LOUD, now);
    assert_eq!(one.process(&mut samples, Layout::Stereo, now), Ok(()));
    assert_eq!(other.process_s16le(&mut bytes, Layout::Stereo, now), Ok(()));
    assert!(samples.iter().any(|x| *x != 0));
    let expected: Vec<u8> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
    assert_eq!(bytes, expected);
    let mut odd = [255_u8; 5];
    let result = other.process_s16le(&mut odd, Layout::Mono, now);
    assert_eq!(result, Err(Fault::Partial));
    assert_eq!(odd, [0; 5]);
}
