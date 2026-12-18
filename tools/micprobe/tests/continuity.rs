use micprobe::dropout::{Options, check};
use micprobe::frame::{Layout, Sku};
use micprobe::synth::{Scene, render};

fn run(s: &Scene, expected: Option<usize>) -> micprobe::dropout::Continuity {
    let r = render(s);
    let mut o = Options::for_rate(96_000);
    o.expected_frames = expected;
    check(&r.capture, &Layout::ul9(s.sku), &o)
}

#[test]
fn clean_capture_has_no_findings() {
    for s in [
        Scene::idle(Sku::Tlv320adc5140, 1.0),
        Scene::playback(Sku::Ak5704, 1.0),
    ] {
        let c = run(&s, Some(96_000));
        assert_eq!(c.leading_zero_frames, 0);
        assert!(c.dropouts.is_empty());
        assert!(c.slot_shifts.is_empty());
        assert_eq!(c.missing_frames, Some(0));
    }
}

#[test]
fn zero_filled_gap_is_found_exactly() {
    let mut s = Scene::playback(Sku::Tlv320adc5140, 1.0);
    s.dropouts = vec![(40_000, 960), (90_000, 6_000)];
    let c = run(&s, None);
    assert_eq!(c.dropouts.len(), 2);
    assert_eq!(
        (c.dropouts[0].start, c.dropouts[0].len, c.dropouts[0].at_end),
        (40_000, 960, false)
    );
    assert_eq!(
        (c.dropouts[1].start, c.dropouts[1].len, c.dropouts[1].at_end),
        (90_000, 6_000, true)
    );
}

#[test]
fn short_gaps_and_leading_zeros_are_not_dropouts() {
    let mut s = Scene::idle(Sku::Tlv320adc5140, 1.0);
    s.dropouts = vec![(0, 500), (50_000, 50)];
    let c = run(&s, None);
    assert_eq!(c.leading_zero_frames, 500);
    assert!(c.dropouts.is_empty());
}

#[test]
fn slot_rotation_is_located_to_the_block() {
    let mut s = Scene::idle(Sku::Tlv320adc5140, 1.0);
    s.slot_rotation = Some((48_000, 1));
    let c = run(&s, None);
    assert_eq!(c.slot_shifts.len(), 1);
    assert_eq!(c.slot_shifts[0].frame, 48_000);
    assert_eq!((c.slot_shifts[0].from, c.slot_shifts[0].to), (3, 2));
}

#[test]
fn missing_frames_against_the_expected_count() {
    let s = Scene::idle(Sku::Tlv320adc5140, 0.5);
    let c = run(&s, Some(50_000));
    assert_eq!(c.missing_frames, Some(2_000));
}
