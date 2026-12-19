use micprobe::dropout::{Continuity, Options, SlotEvent, ZeroKind, check};
use micprobe::frame::{Capture, Layout, Sku};
use micprobe::synth::{Scene, render};

fn run_cap(cap: &Capture, expected: Option<usize>) -> Continuity {
    let mut o = Options::for_rate(96_000);
    o.expected_frames = expected;
    check(cap, &Layout::ul9(Sku::Tlv320adc5140), &o)
}

fn run(s: &Scene, expected: Option<usize>) -> Continuity {
    run_cap(&render(s).capture, expected)
}

#[test]
fn clean_capture_has_no_findings() {
    for s in [
        Scene::idle(Sku::Tlv320adc5140, 1.0),
        Scene::playback(Sku::Ak5704, 1.0),
    ] {
        let c = run(&s, Some(96_000));
        assert_eq!(c.leading_zero_frames, 0);
        assert!(c.zero_runs.is_empty());
        assert!(c.slot_events.is_empty());
        assert_eq!(c.missing_frames, Some(0));
    }
}

#[test]
fn zero_filled_gap_during_playback_is_a_dropout_found_exactly() {
    let mut s = Scene::playback(Sku::Tlv320adc5140, 1.0);
    s.dropouts = vec![(40_000, 960), (90_000, 6_000)];
    let c = run(&s, None);
    let d = c.dropouts();
    assert_eq!(d.len(), 2);
    assert_eq!((d[0].start, d[0].len, d[0].at_end), (40_000, 960, false));
    assert_eq!((d[1].start, d[1].len, d[1].at_end), (90_000, 6_000, true));
}

#[test]
fn all_zero_while_nothing_plays_is_ambiguous_not_a_dropout() {
    let mut s = Scene::idle(Sku::Tlv320adc5140, 1.0);
    s.dropouts = vec![(40_000, 9_600)];
    let c = run(&s, None);
    assert!(c.dropouts().is_empty());
    assert_eq!(c.zero_runs.len(), 1);
    assert_eq!(c.zero_runs[0].kind, ZeroKind::AllSilentNothingPlaying);
    assert_eq!((c.zero_runs[0].start, c.zero_runs[0].len), (40_000, 9_600));
}

#[test]
fn converter_wide_cut_and_mic_cut_are_not_dropouts() {
    let mut cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.5)).capture;
    for ch in cap.channels.iter_mut().take(4) {
        ch[48_000..96_000].iter_mut().for_each(|v| *v = 0);
    }
    let c = run_cap(&cap, None);
    assert!(c.dropouts().is_empty());
    assert_eq!(c.zero_runs.len(), 1);
    assert_eq!(c.zero_runs[0].kind, ZeroKind::ConverterSilent);

    let mut s = Scene::idle(Sku::Tlv320adc5140, 1.5);
    s.mute_cut = Some((48_000, 96_000));
    let c = run(&s, None);
    assert!(c.dropouts().is_empty());
    assert_eq!(c.zero_runs.len(), 1);
    assert_eq!(c.zero_runs[0].kind, ZeroKind::MicsSilent);
    assert_eq!((c.zero_runs[0].start, c.zero_runs[0].len), (48_000, 48_000));
}

#[test]
fn full_cut_with_nothing_playing_is_leading_zero_and_nothing_else() {
    let mut cap = render(&Scene::idle(Sku::Tlv320adc5140, 0.5)).capture;
    cap.channels
        .iter_mut()
        .for_each(|c| c.iter_mut().for_each(|v| *v = 0));
    let c = run_cap(&cap, None);
    assert_eq!(c.leading_zero_frames, cap.frames());
    assert!(c.zero_runs.is_empty());
}

#[test]
fn short_gaps_and_leading_zeros_are_not_reported() {
    let mut s = Scene::playback(Sku::Tlv320adc5140, 1.0);
    s.dropouts = vec![(0, 500), (50_000, 50)];
    let c = run(&s, None);
    assert_eq!(c.leading_zero_frames, 500);
    assert!(c.zero_runs.is_empty());
}

#[test]
fn slot_rotation_is_located_to_the_block() {
    let mut s = Scene::idle(Sku::Tlv320adc5140, 1.0);
    s.slot_rotation = Some((48_000, 1));
    let c = run(&s, None);
    assert_eq!(
        c.slot_events,
        vec![SlotEvent::Shift {
            frame: 48_000,
            from: 3,
            to: 2
        }]
    );
}

#[test]
fn dead_microphone_is_a_silent_slot_not_a_shift() {
    let mut cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    cap.channels[1].iter_mut().for_each(|v| *v = 0);
    let c = run_cap(&cap, None);
    assert_eq!(c.slot_shifts(), 0);
    assert_eq!(c.slot_events, vec![SlotEvent::Silent { frame: 0, slot: 1 }]);

    let mut cap = render(&Scene::playback(Sku::Tlv320adc5140, 1.0)).capture;
    cap.channels[2][48_000..72_000]
        .iter_mut()
        .for_each(|v| *v = 0);
    let c = run_cap(&cap, None);
    assert_eq!(c.slot_shifts(), 0);
    assert_eq!(
        c.slot_events,
        vec![
            SlotEvent::Silent {
                frame: 48_000,
                slot: 2
            },
            SlotEvent::Back {
                frame: 72_000,
                slot: 2
            }
        ]
    );
}

#[test]
fn missing_frames_against_the_expected_count() {
    let s = Scene::idle(Sku::Tlv320adc5140, 0.5);
    let c = run(&s, Some(50_000));
    assert_eq!(c.missing_frames, Some(2_000));
}
