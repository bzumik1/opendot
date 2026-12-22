mod common;

use acoustic_emi_diag::{
    fft::{Fft, segments},
    input::Format,
    level::{a_weight, clipping, dbfs, median, power},
};
use common::*;

const RATE: u32 = 48_000;

#[test]
fn a_full_scale_sine_is_0_dbfs() {
    let channel = measure(sine(RATE, 4.0, 1000.0, 0.0), RATE);
    near(dbfs(channel.level).unwrap(), 0.0, 1e-9);
    near(channel.noise_floor_dbfs().unwrap(), 0.0, 1e-9);
    near(channel.a_weighted_dbfs().unwrap(), 0.0, 0.01);
    near(channel.peak, 1.0, 1e-12);
    near(channel.dc, 0.0, 1e-12);
}

#[test]
fn a_full_scale_square_is_3_dbfs() {
    let square = (0..RATE * 2).map(|n| if n % 48 < 24 { 1.0 } else { -1.0 });
    let channel = measure(square.collect(), RATE);
    near(channel.noise_floor_dbfs().unwrap(), 3.0103, 1e-4);
}

#[test]
fn white_noise_has_its_level_as_the_floor() {
    for (level, seed) in [(-40.0, 1), (-72.5, 2), (-100.0, 3)] {
        let channel = measure(noise(RATE, 5.0, level, seed), RATE);
        near(channel.noise_floor_dbfs().unwrap(), level, 0.1);
        near(dbfs(channel.level).unwrap(), level, 0.1);
    }
}

#[test]
fn sounds_in_less_than_half_of_the_time_do_not_raise_the_floor() {
    let mut samples = noise(RATE, 10.0, -70.0, 4);
    add_sine(&mut samples[..RATE as usize * 4], RATE, 440.0, -20.0);
    let channel = measure(samples, RATE);
    near(channel.noise_floor_dbfs().unwrap(), -70.0, 0.2);
    near(dbfs(channel.level).unwrap(), -20.0 - 3.979, 0.01);
}

#[test]
fn a_weighting_follows_iec_61672() {
    let table = [
        (31.5, -39.4),
        (63.0, -26.2),
        (125.0, -16.1),
        (250.0, -8.6),
        (500.0, -3.2),
        (1000.0, 0.0),
        (2000.0, 1.2),
        (4000.0, 1.0),
        (8000.0, -1.1),
        (16000.0, -6.6),
    ];
    for (hertz, gain) in table {
        near(10.0 * a_weight(hertz).log10(), gain, 0.15);
        let channel = measure(sine(RATE, 3.0, hertz, -20.0), RATE);
        near(channel.a_weighted_dbfs().unwrap(), -20.0 + gain, 0.2);
        near(channel.noise_floor_dbfs().unwrap(), -20.0, 0.1);
    }
    assert_eq!(a_weight(0.0), 0.0);
}

#[test]
fn dba_needs_a_sensitivity() {
    let channel = measure(sine(RATE, 3.0, 1000.0, -60.0), RATE);
    assert_eq!(channel.estimated_dba(None), None);
    near(channel.estimated_dba(Some(-26.0)).unwrap(), 60.0, 0.02);
    near(channel.estimated_dba(Some(-40.0)).unwrap(), 74.0, 0.02);
}

#[test]
fn the_dc_offset_is_exact_and_leaves_the_noise_alone() {
    for offset in [0.0125, -0.25] {
        let mut samples = sine(RATE, 2.0, 1000.0, -40.0);
        samples.iter_mut().for_each(|x| *x += offset);
        let channel = measure(samples, RATE);
        near(channel.dc, offset, 1e-12);
        near(channel.noise_floor_dbfs().unwrap(), -40.0, 1e-6);
        near(channel.peak, 0.01 + offset.abs(), 1e-9);
    }
}

#[test]
fn clipped_samples_are_counted_exactly() {
    let mut samples = sine(RATE, 2.0, 100.0, -20.0);
    samples[1000..1007].fill(1.0);
    samples[2000..2003].fill(-1.0);
    samples[3000] = 0.999;
    let found = measure(samples, RATE).clipping;
    assert_eq!((found.samples, found.longest_run), (10, 7));
    assert_eq!(found.ratio, 10.0 / 96_000.0);
}

#[test]
fn each_format_clips_at_its_own_full_scale() {
    for (format, below) in [
        (Format::S16, 32_766.0 / 32_768.0),
        (Format::S24Packed, 8_388_606.0 / 8_388_608.0),
        (Format::S24, 8_388_606.0 / 8_388_608.0),
        (Format::S32, 8_388_606.0 / 8_388_608.0),
        (Format::Float, 0.999_999),
    ] {
        let limit = format.clips_at();
        assert_eq!(clipping(&[below, -below, 0.0], limit).samples, 0);
        assert_eq!(clipping(&[limit, -1.0, 0.0], limit).samples, 2);
    }
}

#[test]
fn mains_hum_has_exact_lines() {
    for (mains, other) in [(50.0, 1), (60.0, 0)] {
        let mut samples = noise(RATE, 10.0, -90.0, 5);
        for (number, level) in [(1.0, -60.0), (2.0, -72.0), (3.0, -66.0)] {
            add_sine(&mut samples, RATE, number * mains, level);
        }
        let hum = measure(samples, RATE).hum;
        assert!(!hum[other].present, "{:?}", hum[other]);
        assert_eq!((hum[other].total, hum[other].frequency), (0.0, None));
        let hum = hum[1 - other];
        assert!(hum.present && hum.mains == mains);
        near(hum.frequency.unwrap(), mains, 0.01);
        for (line, level) in hum.harmonics.iter().zip([-60.0, -72.0, -66.0]) {
            assert!(line.present);
            near(dbfs(line.power).unwrap(), level, 0.1);
        }
        assert!(hum.harmonics[3..].iter().all(|line| !line.present));
        let total = 0.5 * (1e-6 + 10f64.powf(-7.2) + 10f64.powf(-6.6));
        near(dbfs(hum.total).unwrap(), dbfs(total).unwrap(), 0.1);
    }
}

#[test]
fn hum_is_found_when_the_mains_drift() {
    for mains in [49.8, 50.2] {
        let mut samples = noise(RATE, 10.0, -90.0, 6);
        add_sine(&mut samples, RATE, mains, -65.0);
        add_sine(&mut samples, RATE, 7.0 * mains, -70.0);
        let hum = measure(samples, RATE).hum[0];
        near(hum.frequency.unwrap(), mains, 0.02);
        near(dbfs(hum.harmonics[0].power).unwrap(), -65.0, 0.15);
        near(dbfs(hum.harmonics[6].power).unwrap(), -70.0, 0.15);
    }
}

#[test]
fn hum_of_a_rectifier_is_found_without_its_fundamental() {
    let mut samples = noise(RATE, 10.0, -90.0, 7);
    add_sine(&mut samples, RATE, 100.0, -60.0);
    add_sine(&mut samples, RATE, 200.0, -66.0);
    let hum = measure(samples, RATE).hum;
    assert!(hum[0].present && !hum[0].harmonics[0].present);
    assert!(!hum[1].present);
}

#[test]
fn nothing_else_is_taken_for_hum() {
    let mut shared = noise(RATE, 10.0, -90.0, 8);
    add_sine(&mut shared, RATE, 300.0, -50.0);
    let mut tone = noise(RATE, 10.0, -90.0, 9);
    add_sine(&mut tone, RATE, 440.0, -30.0);
    for samples in [noise(RATE, 10.0, -60.0, 10), shared, tone] {
        let hum = measure(samples, RATE).hum;
        assert!(!hum[0].present && !hum[1].present, "{hum:?}");
    }
}

fn with_pulses(period: f64, count: usize, level: f64) -> Vec<f64> {
    let mut samples = noise(RATE, 12.0, -80.0, 11);
    for number in 0..count {
        let at = ((0.05 + number as f64 * period) * f64::from(RATE)).round() as usize;
        for (n, sample) in samples[at..at + 48].iter_mut().enumerate() {
            *sample += if n % 2 == 0 { level } else { -level };
        }
    }
    samples
}

#[test]
fn wifi_like_bursts_are_counted_and_timed() {
    let found = measure(with_pulses(0.1024, 100, 0.01), RATE).impulses;
    assert_eq!((found.events, found.long_events), (100, 0));
    near(found.per_second, 100.0 / 12.0, 1e-9);
    near(found.period.unwrap(), 0.1024, 1e-5);
    assert!(found.beacon);
    near(found.peak, 0.01, 0.0005);
    assert!((0.008..=0.017).contains(&found.duty), "{}", found.duty);
    let floor = 2.0 * 0.5 * 1e-8;
    let most = 10.0 * (4e-4f64 / floor).log10();
    let excess = found.excess.unwrap();
    assert!(
        (most - 3.5..=most + 0.5).contains(&excess),
        "{excess} {most}"
    );
}

#[test]
fn another_period_is_not_a_beacon() {
    for period in [0.02, 0.1, 0.106] {
        let found = measure(with_pulses(period, 100, 0.01), RATE).impulses;
        assert_eq!(found.events, 100);
        near(found.period.unwrap(), period, 1e-4);
        assert!(!found.beacon);
    }
}

#[test]
fn a_missed_burst_does_not_hide_the_period() {
    let mut samples = with_pulses(0.1024, 100, 0.01);
    for number in [20, 21, 50] {
        let at = ((0.05 + f64::from(number) * 0.1024) * f64::from(RATE)) as usize;
        samples[at - 10..at + 60].fill(0.0);
    }
    let found = measure(samples, RATE).impulses;
    assert_eq!(found.events, 97);
    near(found.period.unwrap(), 0.1024, 1e-5);
}

#[test]
fn irregular_and_rare_bursts_have_no_period() {
    let mut random = Random(12);
    let mut samples = noise(RATE, 12.0, -80.0, 13);
    let mut at = 1000;
    let mut count = 0;
    while at + 10 < samples.len() {
        samples[at] = 0.02;
        at += 1000 + random.below(20_000);
        count += 1;
    }
    let found = measure(samples, RATE).impulses;
    assert_eq!((found.events, found.period), (count, None));
    let found = measure(with_pulses(0.1024, 7, 0.01), RATE).impulses;
    assert_eq!((found.events, found.period, found.beacon), (7, None, false));
}

#[test]
fn long_sounds_and_plain_noise_are_not_bursts() {
    let mut samples = noise(RATE, 6.0, -80.0, 14);
    add_noise(&mut samples[48_000..72_000], -30.0, 15);
    let found = measure(samples, RATE).impulses;
    assert_eq!((found.events, found.long_events), (0, 1));
    assert_eq!((found.excess, found.peak, found.duty), (None, 0.0, 0.0));
    let found = measure(noise(RATE, 10.0, -50.0, 16), RATE).impulses;
    assert_eq!((found.events, found.long_events), (0, 0));
}

#[test]
fn digital_silence_has_no_levels() {
    let channel = measure(silence(RATE, 2.0), RATE);
    assert!(channel.silent);
    assert_eq!(channel.noise_floor_dbfs(), None);
    assert_eq!(channel.a_weighted_dbfs(), None);
    assert_eq!(channel.estimated_dba(Some(-26.0)), None);
    assert!(channel.hum.iter().all(|hum| !hum.present));
    assert_eq!((channel.impulses.events, channel.clipping.samples), (0, 0));
    assert_eq!(channel.dc, 0.0);
}

#[test]
fn a_constant_channel_is_no_noise_and_no_digital_silence() {
    let channel = measure(vec![0.5; RATE as usize * 2], RATE);
    assert!(!channel.silent);
    assert_eq!((channel.dc, channel.noise_floor_dbfs()), (0.5, None));
}

#[test]
fn gain_moves_every_level_by_the_same_amount() {
    let mut random = Random(17);
    for round in 0..8 {
        let mut samples = noise(16_000, 3.0, -50.0, 100 + round);
        add_sine(&mut samples, 16_000, 50.0, -45.0);
        let before = measure(samples.clone(), 16_000);
        let gain = 0.01 + random.unit() * 5.0;
        samples.iter_mut().for_each(|x| *x *= gain);
        let after = measure(samples, 16_000);
        for (a, b) in [
            (before.level, after.level),
            (before.noise_floor, after.noise_floor),
            (before.a_weighted, after.a_weighted),
            (before.hum[0].total, after.hum[0].total),
        ] {
            near(b / a, gain * gain, 1e-9 * gain * gain);
        }
        assert_eq!(before.impulses.events, after.impulses.events);
        near(after.dc, before.dc * gain, 1e-12);
    }
}

#[test]
fn the_spectrum_keeps_the_power() {
    let mut fft = Fft::new(4096);
    let samples = noise(RATE, 5.0, -30.0, 18);
    let (mut total, mut count) = (0.0, 0.0);
    for at in segments(samples.len(), 4096) {
        fft.powers(&samples[at..at + 4096], |_, power| total += power);
        count += 1.0;
    }
    near(total / count / power(&samples), 1.0, 0.01);
}

#[test]
fn the_spectrum_equals_a_direct_transform() {
    let mut random = Random(19);
    let samples: Vec<f64> = (0..64).map(|_| random.unit() - 0.5).collect();
    let angle = |k: usize| std::f64::consts::TAU * k as f64 / 64.0;
    let window: Vec<f64> = (0..64).map(|n| 0.5 - 0.5 * angle(n).cos()).collect();
    let energy: f64 = window.iter().map(|w| w * w).sum();
    let mut seen = 0;
    Fft::new(64).powers(&samples, |k, power| {
        let (mut re, mut im) = (0.0, 0.0);
        for n in 0..64 {
            re += samples[n] * window[n] * angle(k * n).cos();
            im -= samples[n] * window[n] * angle(k * n).sin();
        }
        near(power, (re * re + im * im) * 2.0 / (64.0 * energy), 1e-12);
        seen += 1;
    });
    assert_eq!(seen, 31);
}

#[test]
fn the_median_equals_the_sorted_middle() {
    let mut random = Random(20);
    for length in 1..60 {
        let mut values: Vec<f64> = (0..length).map(|_| random.unit()).collect();
        let mut sorted = values.clone();
        sorted.sort_by(f64::total_cmp);
        let expected = (sorted[(length - 1) / 2] + sorted[length / 2]) / 2.0;
        near(median(&mut values), expected, 1e-15);
    }
    assert_eq!(median(&mut []), 0.0);
}

#[test]
fn every_supported_rate_gives_the_same_answer() {
    for rate in [8_000, 11_025, 16_000, 44_100, 96_000, 192_000] {
        let mut samples = noise(rate, 4.0, -80.0, 21);
        add_sine(&mut samples, rate, 50.0, -50.0);
        let channel = measure(samples, rate);
        near(channel.noise_floor_dbfs().unwrap(), -50.0, 0.05);
        assert!(channel.hum[0].present && !channel.hum[1].present, "{rate}");
        near(dbfs(channel.hum[0].total).unwrap(), -50.0, 0.1);
        assert_eq!(channel.impulses.events, 0);
    }
}
