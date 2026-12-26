use micprobe::frame::Layout;
use micprobe::frame::Sku;
use micprobe::ident::{Activity, Reference, Verdict, identify};
use micprobe::synth::{Scene, render};

fn verdict(scene: &Scene) -> (Verdict, Vec<String>) {
    let r = render(scene);
    let id = identify(&r.capture, &Layout::ul9(scene.sku));
    (id.verdict, id.notes)
}

#[test]
fn idle_capture_cannot_prove_the_reference() {
    for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
        let (v, notes) = verdict(&Scene::idle(sku, 0.5));
        assert_eq!(v, Verdict::Unverifiable);
        assert!(notes.iter().any(|n| n.contains("needs playback")));
    }
}

#[test]
fn playback_capture_has_consistent_slots_and_an_unproven_reference() {
    for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
        let s = Scene::playback(sku, 0.5);
        let id = identify(&render(&s).capture, &Layout::ul9(sku));
        assert_eq!(id.converter, Verdict::Consistent, "{:?}", id.notes);
        assert_eq!(id.reference, Reference::LiveUnproven);
        assert_eq!(id.verdict, Verdict::Unverifiable);
    }
}

#[test]
fn rotated_slots_are_a_mismatch_with_the_offset() {
    let mut s = Scene::playback(Sku::Tlv320adc5140, 0.5);
    s.slot_rotation = Some((0, 1));
    let (v, notes) = verdict(&s);
    assert_eq!(v, Verdict::Mismatch);
    assert!(notes.iter().any(|n| n.contains("[2]")), "{notes:?}");
    assert!(
        notes
            .iter()
            .any(|n| n.contains("rotation of the converter slots by 3")),
        "{notes:?}"
    );
}

#[test]
fn live_unwired_slot_is_a_mismatch() {
    let mut s = Scene::playback(Sku::Tlv320adc5140, 0.5);
    s.unwired_dbfs = -40.0;
    let (v, notes) = verdict(&s);
    assert_eq!(v, Verdict::Mismatch);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("quiet converter slots are []"))
    );
}

#[test]
fn one_dead_microphone_is_a_mismatch() {
    let s = Scene::playback(Sku::Tlv320adc5140, 0.5);
    let mut r = render(&s);
    r.capture.channels[1].iter_mut().for_each(|v| *v = 0);
    let id = identify(&r.capture, &Layout::ul9(s.sku));
    assert_eq!(id.verdict, Verdict::Mismatch);
    assert_eq!(id.channels[1].activity, Activity::DigitalZero);
    assert!(
        id.notes
            .iter()
            .any(|n| n.starts_with("ch1 (mic1) is digital-zero"))
    );
}

#[test]
fn all_microphones_silent_is_unverifiable_not_consistent() {
    let mut s = Scene::playback(Sku::Tlv320adc5140, 0.5);
    s.mute_cut = Some((0, s.frames));
    let (v, notes) = verdict(&s);
    assert_eq!(v, Verdict::Unverifiable);
    assert!(notes.iter().any(|n| n.contains("every microphone slot")));
}

#[test]
fn wrong_channel_count_is_a_mismatch() {
    let s = Scene::idle(Sku::Tlv320adc5140, 0.1);
    let mut r = render(&s);
    r.capture.channels.pop();
    let id = identify(&r.capture, &Layout::ul9(s.sku));
    assert_eq!(id.verdict, Verdict::Mismatch);
}
