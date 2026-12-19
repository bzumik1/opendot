mod common;

use common::sine;
use micprobe::decimate::Decimator;
use micprobe::frame::{Layout, Sku};
use micprobe::level::{db_power, power};
use micprobe::split::FrontEnd;
use micprobe::sync::{estimate_lag, track};
use micprobe::synth::{Rng, Scene, render};

fn gain_db(hz: f64) -> f64 {
    let x = sine(96_000, hz, -10.0, 96_000);
    let y = Decimator::to_voice(96_000).unwrap().run(&x);
    db_power(power(&y[200..])) - db_power(power(&x))
}

#[test]
fn voice_decimator_passband_and_stopband() {
    for hz in [100.0, 1000.0, 3000.0, 6000.0] {
        assert!(gain_db(hz).abs() < 0.1, "{hz} Hz: {}", gain_db(hz));
    }
    for hz in [9_500.0, 10_000.0, 12_000.0, 20_000.0, 30_000.0, 40_000.0] {
        assert!(gain_db(hz) < -60.0, "{hz} Hz: {}", gain_db(hz));
    }
}

#[test]
fn decimator_streams_like_one_shot() {
    let mut rng = Rng::new(7);
    let x: Vec<f64> = (0..10_007).map(|_| rng.gauss() * 0.1).collect();
    let whole = Decimator::to_voice(96_000).unwrap().run(&x);
    let mut d = Decimator::to_voice(96_000).unwrap();
    let mut parts = Vec::new();
    for c in x.chunks(331) {
        d.process(c, &mut parts);
    }
    assert_eq!(whole, parts);
    assert_eq!(d.input_delay() % d.factor(), 0);
}

#[test]
fn decimator_rejects_rates_that_do_not_divide() {
    assert!(Decimator::to_voice(44_100).is_none());
    assert!(Decimator::to_voice(48_000).is_some());
}

#[test]
fn recovers_echo_lag_at_both_rates() {
    let s = Scene::playback(Sku::Tlv320adc5140, 1.0);
    let r = render(&s);
    let refx = r.capture.normalised(4);
    for (k, ch) in [0usize, 1, 2].into_iter().enumerate() {
        let mic = r.capture.normalised(ch);
        let full = estimate_lag(&refx, &mic, 0, 120).unwrap();
        assert!(full.confident());
        assert_eq!(full.lag, s.echo_lag[k] as i64);
        assert!(!full.inverted);
        let rv = Decimator::to_voice(96_000).unwrap().run(&refx);
        let mv = Decimator::to_voice(96_000).unwrap().run(&mic);
        let v = estimate_lag(&rv, &mv, 0, 320).unwrap();
        assert!(v.confident());
        assert!(
            (v.lag * 6 - s.echo_lag[k] as i64).abs() <= 3,
            "{} vs {}",
            v.lag,
            s.echo_lag[k]
        );
    }
}

#[test]
fn independent_noise_gives_no_confident_lag() {
    let mut rng = Rng::new(11);
    let a: Vec<f64> = (0..32_000).map(|_| rng.gauss()).collect();
    let b: Vec<f64> = (0..32_000).map(|_| rng.gauss()).collect();
    assert!(!estimate_lag(&a, &b, 0, 320).unwrap().confident());
    assert!(estimate_lag(&a, &vec![0.0; 32_000], 0, 320).is_none());
}

#[test]
fn inverted_reference_is_reported() {
    let mut rng = Rng::new(3);
    let a: Vec<f64> = (0..20_000).map(|_| rng.gauss()).collect();
    let b: Vec<f64> = (0..20_000)
        .map(|i| if i >= 5 { -a[i - 5] } else { 0.0 })
        .collect();
    let e = estimate_lag(&a, &b, 0, 50).unwrap();
    assert_eq!(e.lag, 5);
    assert!(e.inverted);
}

#[test]
fn track_reports_a_lag_jump() {
    let mut rng = Rng::new(5);
    let n = 16_000 * 4;
    let a: Vec<f64> = (0..n).map(|_| rng.gauss()).collect();
    let b: Vec<f64> = (0..n)
        .map(|i| {
            let lag = if i < n / 2 { 8 } else { 14 };
            if i >= lag { a[i - lag] } else { 0.0 }
        })
        .collect();
    let (est, jumps) = track(&a, &b, 8000, 0, 64);
    assert_eq!(est.len(), 8);
    assert_eq!(jumps.len(), 1);
    assert_eq!((jumps[0].from, jumps[0].to), (8, 14));
    assert_eq!(jumps[0].window, 4);
}

#[test]
fn front_end_keeps_the_lag_between_microphones_and_reference() {
    let s = Scene::playback(Sku::Tlv320adc5140, 1.0);
    let r = render(&s);
    let mut fe = FrontEnd::new(&Layout::ul9(s.sku), false).unwrap();
    let out = fe.process(&r.capture.channels);
    assert!(out.wideband.is_empty());
    assert_eq!(out.voice_mics.len(), 3);
    assert_eq!(out.voice_refs.len(), 2);
    assert_eq!(out.voice_mics[0].len(), r.capture.frames() / 6);
    let refv: Vec<f64> = out.voice_refs[0].iter().map(|&v| f64::from(v)).collect();
    let micv: Vec<f64> = out.voice_mics[0].iter().map(|&v| f64::from(v)).collect();
    assert_eq!(estimate_lag(&refv, &micv, 0, 320).unwrap().lag, 8);
}
