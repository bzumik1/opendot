use opendot_ultrasound_presence::{Carrier, Config, HARD_CEILING_DBFS, Rate, Timing, to_s16};
use std::{f64::consts::TAU, time::Duration};

fn config(rate: Rate, hz: u32, level: f32, ramp: u64) -> Config {
    let timing = Timing {
        ramp: Duration::from_millis(ramp),
        ..Timing::default()
    };
    Config::new(rate, hz, level, timing).unwrap()
}

fn ceiling() -> f32 {
    10f32.powf(HARD_CEILING_DBFS / 20.0)
}

fn audible(samples: &[f32], rate: Rate) -> f64 {
    let rate = f64::from(rate.hz());
    let mut worst = 0.0f64;
    let length = samples.len() as f64;
    let mut hz = 100.0;
    while hz <= 16_000.0 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, sample) in samples.iter().enumerate() {
            let shape = 0.5 - 0.5 * (TAU * n as f64 / length).cos();
            let (sin, cos) = (TAU * hz * n as f64 / rate).sin_cos();
            re += f64::from(*sample) * cos * shape;
            im += f64::from(*sample) * sin * shape;
        }
        worst = worst.max(4.0 * re.hypot(im) / length);
        hz += 137.0;
    }
    20.0 * worst.max(1.0e-12).log10()
}

#[test]
fn no_sequence_of_commands_leaves_the_limits() {
    let mut seed = 5u64;
    let mut next = |limit: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % limit
    };
    for round in 0..60 {
        let rate = Rate::ALL[round % 2];
        let span = u64::from(rate.carrier_max_hz() - 18_000);
        let hz = 18_000 + next(span + 1) as u32;
        let level = -24.0 - next(37) as f32;
        let peak = 10f32.powf(level / 20.0) * 1.000_01;
        let mut carrier = Carrier::new(&config(rate, hz, level, 50 + next(951)));
        assert!(carrier.silent());
        for _ in 0..40 {
            match next(4) {
                0 => carrier.cut(),
                1 => carrier.release(),
                _ => carrier.start(),
            }
            let mut out = vec![f32::NAN; next(9_000) as usize];
            carrier.render(&mut out);
            for sample in out {
                assert!(sample == 0.0 || sample.is_normal());
                assert!(sample.abs() <= peak && sample.abs() <= ceiling());
                assert!(to_s16(sample).unsigned_abs() <= 2_067);
            }
        }
    }
}

#[test]
fn a_cut_silences_the_very_next_sample_and_forgets_the_phase() {
    let mut carrier = Carrier::new(&config(Rate::Hz48000, 21_000, -24.0, 50));
    let mut first = [0.0; 4_800];
    carrier.start();
    carrier.render(&mut first);
    assert!(carrier.steady());
    carrier.cut();
    let mut out = [1.0; 4_800];
    carrier.render(&mut out);
    assert!(out.iter().all(|sample| sample.to_bits() == 0));
    carrier.start();
    carrier.render(&mut out);
    assert_eq!(out, first);
}

#[test]
fn the_ramp_is_monotonic_and_turns_without_a_step() {
    for rate in Rate::ALL {
        let mut carrier = Carrier::new(&config(rate, 21_000, -24.0, 200));
        let mut out = vec![0.0; rate.hz() as usize];
        let (up, rest) = out.split_at_mut(rate.hz() as usize / 10);
        carrier.start();
        carrier.render(up);
        carrier.release();
        carrier.render(rest);
        assert!(carrier.silent());
        let block = rate.hz() as usize / 1_000;
        let peaks: Vec<f32> = out
            .chunks(block)
            .map(|c| c.iter().fold(0.0f32, |a, s| a.max(s.abs())))
            .collect();
        let top = peaks
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap()
            .0;
        assert!((99..=101).contains(&top), "{top}");
        for pair in peaks.windows(2) {
            assert!((pair[1] - pair[0]).abs() < ceiling() * 0.02);
        }
        assert!(peaks[205..].iter().all(|peak| *peak == 0.0));
    }
}

#[test]
fn ramps_put_nothing_audible_below_the_carrier() {
    for rate in Rate::ALL {
        for hz in [18_000, 21_000, 22_000] {
            for ramp in [50, 200] {
                let mut carrier = Carrier::new(&config(rate, hz, -24.0, ramp));
                let third = rate.hz() as usize / 2;
                let mut out = vec![0.0; 3 * third];
                carrier.render(&mut out[..third / 2]);
                carrier.start();
                carrier.render(&mut out[third / 2..2 * third]);
                carrier.release();
                carrier.render(&mut out[2 * third..]);
                let up = audible(&out[..third], rate);
                let down = audible(&out[2 * third - third / 2..2 * third + third / 2], rate);
                println!("{rate:?} {hz} {ramp} ms: {up:.0} {down:.0} dBFS");
                assert!(up < -130.0 && down < -130.0);
            }
        }
    }
}

#[test]
fn a_hard_start_would_be_heard_and_the_test_would_see_it() {
    let rate = Rate::Hz48000;
    let mut out = vec![0.0; 24_000];
    for (n, sample) in out.iter_mut().enumerate().skip(12_000) {
        *sample = (0.063 * (TAU * 21_000.0 * n as f64 / 48_000.0 + 1.0).sin()) as f32;
    }
    assert!(audible(&out, rate) > -110.0);
}
