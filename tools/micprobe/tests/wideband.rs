use micprobe::frame::{Layout, Sku};
use micprobe::split::FrontEnd;
use micprobe::synth::{Scene, render};
use micprobe::timeline::{Anchor, TimedReading};
use micprobe::tone::sine_rms_dbfs;

fn quiet_ultrasonic() -> Scene {
    let mut s = Scene::idle(Sku::Tlv320adc5140, 0.5);
    s.mic_floor_dbfs = -140.0;
    s.ultrasonic = Some((30_000.0, -50.0));
    s
}

#[test]
fn wideband_tap_holds_the_ultrasonic_band_and_the_voice_branch_does_not() {
    let s = quiet_ultrasonic();
    let r = render(&s);
    let mut fe = FrontEnd::new(&Layout::ul9(s.sku), true).unwrap();
    let out = fe.process(&r.capture.channels);
    assert_eq!(out.wideband.len(), 3);
    for w in &out.wideband {
        assert_eq!(w.len(), r.capture.frames());
        let x: Vec<f64> = w.iter().map(|&v| f64::from(v)).collect();
        let db = sine_rms_dbfs(&x, 96_000, 30_000.0);
        assert!((db + 50.0).abs() < 0.5, "wideband {db}");
    }
    for v in &out.voice_mics {
        let x: Vec<f64> = v[100..].iter().map(|&v| f64::from(v)).collect();
        let aliased = sine_rms_dbfs(&x, 16_000, 2_000.0);
        assert!(aliased < -110.0, "voice alias {aliased}");
    }
}

#[test]
fn wideband_tap_is_the_gated_input_unchanged() {
    let s = Scene::playback(Sku::Tlv320adc5140, 0.2);
    let r = render(&s);
    let mut fe = FrontEnd::new(&Layout::ul9(s.sku), true).unwrap();
    let out = fe.process(&r.capture.channels);
    for (k, ch) in [0usize, 1, 2].into_iter().enumerate() {
        let expected: Vec<f32> = r.capture.normalised(ch).iter().map(|&v| v as f32).collect();
        assert_eq!(out.wideband[k], expected);
    }
}

#[test]
fn closed_gate_silences_both_branches() {
    let s = quiet_ultrasonic();
    let mut r = render(&s);
    let layout = Layout::ul9(s.sku);
    let mut gate =
        micprobe::mute::Gate::new(micprobe::mute::Policy::synthetic(96_000), layout.mics());
    gate.anchor(Anchor::nominal(r.capture.frames() as u64, 96_000));
    gate.observe(TimedReading {
        reading: micprobe::mute::MuteReading::Unknown,
        taken_ns: 0,
    });
    gate.process(&mut r.capture.channels);
    let mut fe = FrontEnd::new(&layout, true).unwrap();
    let out = fe.process(&r.capture.channels);
    assert!(out.wideband.iter().flatten().all(|&v| v == 0.0));
    assert!(out.voice_mics.iter().flatten().all(|&v| v == 0.0));
}
