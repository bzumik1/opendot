use crate::source::Source;
use mic_ipc::frame::{CLEAN_BYTES, HEADER_BYTES, Kind, check_payload, check_reply_header, header};

const KINDS: [Kind; 5] = [
    Kind::AudioPcm,
    Kind::RefPcm,
    Kind::MuteReset,
    Kind::Ping,
    Kind::Pong,
];

pub fn frames(data: &[u8]) {
    let mut source = Source::new(data);
    let expected = source.pick(&KINDS);
    let sequence = source.number();
    let mut bytes = source.array::<HEADER_BYTES>();
    if source.bool() {
        let length = expected.reply_bytes().unwrap_or(0);
        let payload = vec![source.byte(); length];
        if let Some(mut good) = header(expected, sequence, &payload) {
            good[source.below(HEADER_BYTES)] ^= source.byte();
            bytes = good;
        }
    }
    if let Ok(length) = check_reply_header(&bytes, expected, sequence) {
        assert!(length <= CLEAN_BYTES);
        let payload = vec![source.byte(); length];
        let valid = header(expected, sequence, &payload).expect("a header");
        assert_eq!(check_payload(&bytes, &payload).is_ok(), bytes == valid);
        assert_eq!(check_reply_header(&valid, expected, sequence), Ok(length));
    }
}
