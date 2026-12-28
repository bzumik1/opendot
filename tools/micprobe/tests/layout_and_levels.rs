use micprobe::frame::{Capture, Layout, Role, Sku, UL9_CHANNELS, UL9_RATE};
use micprobe::level::{FLOOR_DB, measure};

#[test]
fn ul9_layout_matches_the_documented_assumption() {
    for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
        let l = Layout::ul9(sku);
        assert_eq!(l.rate, UL9_RATE);
        assert_eq!(l.channels(), UL9_CHANNELS);
        assert_eq!(l.mics(), vec![0, 1, 2]);
        assert_eq!(l.unwired(), vec![3]);
        assert_eq!(l.refs(), vec![4, 5]);
        assert_eq!(l.roles[4], Role::Reference(0));
        assert!(l.routes.contains(&("O30 I40 Switch", 1)));
        assert!(l.routes.contains(&("O31 I41 Switch", 1)));
    }
}

#[test]
fn ak5704_routes_reverse_the_converter_slots() {
    let tlv = Layout::ul9(Sku::Tlv320adc5140);
    let akm = Layout::ul9(Sku::Ak5704);
    assert_eq!(tlv.routes[0].0, "O26 I42 Switch");
    assert_eq!(tlv.routes[3].0, "O29 I45 Switch");
    assert_eq!(akm.routes[0].0, "O26 I45 Switch");
    assert_eq!(akm.routes[3].0, "O29 I42 Switch");
}

#[test]
fn s32le_round_trip_and_trailing_bytes() {
    let mut cap = Capture::silent(UL9_RATE, 6, 3);
    cap.channels[0] = vec![1, -1, i32::MIN];
    cap.channels[5] = vec![i32::MAX, 7, 0];
    let mut bytes = cap.to_s32le();
    assert_eq!(bytes.len(), 3 * 6 * 4);
    let back = Capture::from_s32le(&bytes, 6, UL9_RATE);
    assert_eq!(back.capture, cap);
    assert_eq!(back.trailing_bytes, 0);
    bytes.extend_from_slice(&[1, 2, 3, 4, 5]);
    let cut = Capture::from_s32le(&bytes, 6, UL9_RATE);
    assert_eq!(cut.capture.frames(), 3);
    assert_eq!(cut.trailing_bytes, 5);
}

#[test]
fn every_sample_is_decoded_into_its_channel_for_any_channel_count() {
    let bytes: Vec<u8> = (0..1003).map(|i| (i * 7 + i / 13) as u8).collect();
    let mut out = Vec::new();
    for channels in (1..=8).chain([6, 2]) {
        Capture::decode_s32le(&bytes, channels, &mut out);
        let frames = bytes.len() / (channels * 4);
        let expected: Vec<Vec<i32>> = (0..channels)
            .map(|c| {
                (0..frames)
                    .map(|f| {
                        let at = (f * channels + c) * 4;
                        i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
                    })
                    .collect()
            })
            .collect();
        assert_eq!(out, expected, "{channels} channels");
    }
}

#[test]
fn levels_of_known_signals() {
    let n = 96_000;
    let fs: Vec<i32> = (0..n)
        .map(|i| {
            let v = (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 96_000.0).sin();
            (v * 2_147_483_000.0) as i32
        })
        .collect();
    let l = measure(&fs);
    assert!((l.rms_dbfs + 3.01).abs() < 0.02, "{}", l.rms_dbfs);
    assert!(l.peak_dbfs.abs() < 0.01);
    assert_eq!(
        l.digital_zero,
        1.0 / n as f64 * fs.iter().filter(|&&v| v == 0).count() as f64
    );
    assert!(l.low_byte_used > 0.9);

    let z = measure(&vec![0; 100]);
    assert_eq!(z.rms_dbfs, FLOOR_DB);
    assert_eq!(z.digital_zero, 1.0);

    let clip = measure(&[i32::MAX, i32::MIN, 0, 0x100]);
    assert_eq!(clip.clipped, 2);
    assert_eq!(clip.low_byte_used, 0.25);
}
