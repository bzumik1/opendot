use mic_ipc::frame::{
    CLEAN_BYTES, FrameError, HEADER_BYTES, Kind, MICS_BYTES, REFERENCE_BYTES, check_payload,
    check_reply_header, crc32, header,
};

fn ramp(length: usize) -> Vec<u8> {
    (0..=250).cycle().take(length).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn headers_match_vectors_computed_elsewhere() {
    let cases = [
        (
            Kind::Ping,
            1,
            0,
            "4f444d4901040000000000000100000000000000be00ba7f",
        ),
        (
            Kind::Pong,
            1,
            0,
            "4f444d490105000000000000010000000000000056db41c6",
        ),
        (
            Kind::MuteReset,
            2,
            0,
            "4f444d49010300000000000002000000000000004708346a",
        ),
        (
            Kind::RefPcm,
            3,
            REFERENCE_BYTES,
            "4f444d4901020000003c0000030000000000000029788a89",
        ),
        (
            Kind::AudioPcm,
            4,
            MICS_BYTES,
            "4f444d4901010000005a00000400000000000000a8a73b23",
        ),
        (
            Kind::AudioPcm,
            0x0102_0304_0506_0708,
            CLEAN_BYTES,
            "4f444d4901010000800200000807060504030201da4d3d85",
        ),
    ];
    for (kind, sequence, length, expected) in cases {
        let bytes = header(kind, sequence, &ramp(length));
        assert_eq!(bytes.map(|bytes| hex(&bytes)).as_deref(), Some(expected));
    }
}

#[test]
fn checksum_is_crc32_ieee() {
    assert_eq!(crc32([b"1234", b"56789"]), 0xCBF4_3926);
}

#[test]
fn replies_round_trip() {
    for (kind, length) in [
        (Kind::AudioPcm, CLEAN_BYTES),
        (Kind::MuteReset, 0),
        (Kind::Pong, 0),
    ] {
        let payload = ramp(length);
        let bytes = header(kind, 7, &payload).unwrap_or_default();
        assert_eq!(check_reply_header(&bytes, kind, 7), Ok(length));
        assert_eq!(check_payload(&bytes, &payload), Ok(()));
    }
}

#[test]
fn bad_reply_headers_are_refused() {
    let good = header(Kind::AudioPcm, 7, &ramp(CLEAN_BYTES)).unwrap_or_default();
    let with = |index: usize, value: u8| {
        let mut bytes = good;
        if let Some(byte) = bytes.get_mut(index) {
            *byte = value;
        }
        check_reply_header(&bytes, Kind::AudioPcm, 7)
    };
    assert_eq!(with(0, b'X'), Err(FrameError::Magic));
    assert_eq!(with(4, 0), Err(FrameError::Version(0)));
    assert_eq!(with(4, 2), Err(FrameError::Version(2)));
    assert_eq!(with(5, 0), Err(FrameError::Kind(0)));
    assert_eq!(with(5, 9), Err(FrameError::Kind(9)));
    assert_eq!(with(5, 2), Err(FrameError::Unexpected(Kind::RefPcm)));
    assert_eq!(with(5, 3), Err(FrameError::Unexpected(Kind::MuteReset)));
    assert_eq!(with(6, 1), Err(FrameError::Reserved));
    assert_eq!(with(7, 1), Err(FrameError::Reserved));
    assert_eq!(with(8, 0x81), Err(FrameError::Length(641)));
    assert_eq!(with(11, 0xFF), Err(FrameError::Length(0xFF00_0280)));
    assert_eq!(with(12, 6), Err(FrameError::Sequence(6)));
}

#[test]
fn every_changed_bit_is_refused() {
    let payload = ramp(CLEAN_BYTES);
    let good = header(Kind::AudioPcm, 7, &payload).unwrap_or_default();
    let accepted = |bytes: &[u8; HEADER_BYTES], payload: &[u8]| {
        check_reply_header(bytes, Kind::AudioPcm, 7).is_ok()
            && check_payload(bytes, payload).is_ok()
    };
    assert!(accepted(&good, &payload));
    for bit in 0..HEADER_BYTES * 8 {
        let mut bytes = good;
        if let Some(byte) = bytes.get_mut(bit / 8) {
            *byte ^= 1 << (bit % 8);
        }
        assert!(!accepted(&bytes, &payload), "header bit {bit}");
    }
    for bit in 0..CLEAN_BYTES * 8 {
        let mut changed = payload.clone();
        if let Some(byte) = changed.get_mut(bit / 8) {
            *byte ^= 1 << (bit % 8);
        }
        assert!(!accepted(&good, &changed), "payload bit {bit}");
    }
}
