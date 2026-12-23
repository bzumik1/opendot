use proptest::{
    collection::vec,
    prelude::*,
    test_runner::{RngSeed, TestCaseError, TestRunner},
};
use security_fuzz::TARGETS;

fn check(name: &str, data: &[u8]) {
    let target = TARGETS.iter().find(|target| target.name == name);
    target.expect(name).check(data);
}

fn config() -> ProptestConfig {
    let cases = std::env::var("SECURITY_FUZZ_CASES").map_or(256, |text| text.parse().unwrap());
    ProptestConfig {
        cases,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x6f70_656e_646f_7421),
        ..ProptestConfig::default()
    }
}

fn varint() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        any::<u64>().prop_map(|value| shortest(value >> (value % 64))),
        vec(0x80u8..=0xff, 0..12),
        (0usize..12, 0u8..0x80).prop_map(|(count, last)| [vec![0x80; count], vec![last]].concat()),
    ]
}

fn shortest(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

fn bytes(most: usize) -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 0..most)
}

fn field() -> impl Strategy<Value = Vec<u8>> {
    let honest = bytes(24).prop_map(|data| [shortest(data.len() as u64), data].concat());
    let lying = (varint(), bytes(24)).prop_map(|(length, data)| [length, data].concat());
    (0u8..=0x7f, prop_oneof![honest, lying, varint()])
        .prop_map(|(tag, value)| [vec![tag], value].concat())
}

fn message() -> impl Strategy<Value = Vec<u8>> {
    vec(field(), 0..8).prop_map(|fields| fields.concat())
}

fn frame() -> impl Strategy<Value = Vec<u8>> {
    let honest = (0u64..140, message()).prop_map(|(kind, payload)| {
        let length = shortest(payload.len() as u64);
        [vec![0], length, shortest(kind), payload].concat()
    });
    let lying = (any::<u8>(), varint(), varint(), bytes(32))
        .prop_map(|(mark, length, kind, payload)| [vec![mark % 3], length, kind, payload].concat());
    prop_oneof![4 => honest, 1 => lying]
}

fn name() -> impl Strategy<Value = Vec<u8>> {
    let label = prop_oneof![
        Just(b"\x05local".to_vec()),
        Just(b"\x04_tcp".to_vec()),
        Just(b"\x0c_esphomelib".to_vec()),
        (0u8..=0xff, bytes(8)).prop_map(|(length, text)| [vec![length], text].concat()),
        (0xc0u8..=0xff, any::<u8>()).prop_map(|(high, low)| vec![high, low]),
    ];
    (vec(label, 0..6), any::<bool>()).prop_map(|(mut labels, ended)| {
        if ended {
            labels.push(vec![0]);
        }
        labels.concat()
    })
}

fn chunk() -> impl Strategy<Value = Vec<u8>> {
    let format = (
        0u16..4,
        0u32..100_000,
        prop_oneof![Just(16u16), any::<u16>()],
    )
        .prop_map(|(channels, rate, bits)| {
            let align = channels.wrapping_mul(bits / 8);
            let mut out = b"fmt \x10\0\0\0\x01\0".to_vec();
            out.extend(channels.to_le_bytes());
            out.extend(rate.to_le_bytes());
            out.extend(rate.wrapping_mul(u32::from(align)).to_le_bytes());
            out.extend(align.to_le_bytes());
            out.extend(bits.to_le_bytes());
            out
        });
    let size = prop_oneof![0u32..40, any::<u32>(), Just(u32::MAX)];
    let other = (
        prop_oneof![Just(b"data"), Just(b"LIST"), Just(b"fmt ")],
        size,
        bytes(40),
    )
        .prop_map(|(name, size, body)| [&name[..], &size.to_le_bytes(), &body].concat());
    prop_oneof![format, other]
}

fn header() -> impl Strategy<Value = Vec<u8>> {
    let number = prop_oneof![
        (0u32..64).prop_map(|value| value.to_string()),
        any::<u128>().prop_map(|value| value.to_string()),
        "[ +-]{0,2}[0-9a-fx]{0,20}",
    ];
    prop_oneof![
        number.prop_map(|value| format!("Content-Length: {value}\r\n").into_bytes()),
        "(chunked|gzip|chunked, chunked|CHUNKED)"
            .prop_map(|value| format!("Transfer-Encoding: {value}\r\n").into_bytes()),
        bytes(24).prop_map(|value| [b"X: ", &value[..], b"\r\n"].concat()),
        "[ -~]{0,24}\r?\n".prop_map(String::into_bytes),
    ]
}

fn element(depth: u32) -> BoxedStrategy<Vec<u8>> {
    let leaf = (any::<u8>(), vec(any::<u8>(), 0..5), bytes(20))
        .prop_map(|(tag, length, body)| [vec![tag], length, body].concat());
    let time = "[0-9]{12,14}Z".prop_map(|text| {
        let tag = if text.len() == 13 { 0x17 } else { 0x18 };
        [&[tag, text.len() as u8], text.as_bytes()].concat()
    });
    let leaf = prop_oneof![leaf, time];
    leaf.prop_recursive(depth, 32, 4, |inner| {
        (
            prop_oneof![Just(0x30u8), Just(0xa0), any::<u8>()],
            vec(inner, 0..4),
        )
            .prop_map(|(tag, parts)| {
                let body = parts.concat();
                let length = match body.len() {
                    short @ 0..128 => vec![short as u8],
                    long => vec![0x82, (long >> 8) as u8, long as u8],
                };
                [vec![tag], length, body].concat()
            })
    })
    .boxed()
}

#[test]
fn any_bytes_are_safe_for_every_target() {
    for target in TARGETS {
        let cases = config().cases / 8;
        let mut runner = TestRunner::new(ProptestConfig { cases, ..config() });
        let longest = target.longest.min(1024);
        let result = runner.run(&vec(any::<u8>(), 0..=longest), |data| {
            let safe = std::panic::catch_unwind(|| target.check(&data));
            safe.map_err(|_| TestCaseError::fail(target.name))
        });
        if let Err(error) = result {
            panic!("{}: {error}", target.name);
        }
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn varints_are_read_or_refused(data in varint()) {
        check("proto_varint", &data);
    }

    #[test]
    fn messages_are_read_or_refused(data in message()) {
        for name in ["proto_fields", "voice_messages", "output_raw", "time_payload"] {
            check(name, &data);
        }
    }

    #[test]
    fn api_streams_are_answered_in_whole_frames(
        choices in 0u8..16,
        frames in vec(frame(), 0..8),
        cut in any::<prop::sample::Index>(),
    ) {
        let mut stream = b"\x00\x00\x01".to_vec();
        stream.extend(frames.concat());
        check("proto_frame", &stream[3..]);
        stream.truncate(cut.index(stream.len() + 1));
        stream.insert(0, choices);
        check("api_raw", &stream);
    }

    #[test]
    fn dns_names_and_counts_are_bounded(
        count in prop_oneof![0u16..4, any::<u16>()],
        questions in vec((name(), any::<[u8; 4]>()), 0..5),
    ) {
        let mut packet = vec![0; 12];
        packet[4..6].copy_from_slice(&count.to_be_bytes());
        for (name, kind) in questions {
            packet.extend(name);
            packet.extend(kind);
        }
        check("mdns_packet", &packet);
    }

    #[test]
    fn wav_chunks_agree_with_the_strict_reader(chunks in vec(chunk(), 0..5)) {
        check("wav_stream", &[&b"RIFF\0\0\0\0WAVE"[..], &chunks.concat()].concat());
    }

    #[test]
    fn http_heads_agree_with_the_strict_reader(
        headers in vec(header(), 0..5),
        body in prop_oneof![
            bytes(64),
            "([0-9a-f]{1,17}(;x)?\r\n[a-z]{0,12}\r\n){0,4}0\r\n\r\n".prop_map(String::into_bytes),
        ],
    ) {
        let head = [&b"HTTP/1.1 200 OK\r\n"[..], &headers.concat(), b"\r\n"].concat();
        check("http_response", &[head, body].concat());
    }

    #[test]
    fn der_elements_never_pass_their_parent(data in element(5)) {
        check("https_der", &data);
    }

    #[test]
    fn text_that_is_not_utf8_is_refused(head in "[ -~]{0,20}", tail in vec(0x80u8..=0xff, 1..8)) {
        let data = [head.as_bytes(), &tail].concat();
        for name in ["noise_key_file", "api_identity", "name_file", "ota_link", "ota_replies"] {
            check(name, &data);
        }
    }
}
