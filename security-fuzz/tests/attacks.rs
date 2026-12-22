use security_fuzz::{TARGETS, corpus::read};

fn check(name: &str, data: &[u8]) {
    let target = TARGETS.iter().find(|target| target.name == name);
    target.expect(name).check(data);
}

fn frame(length: u64, kind: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0];
    for mut value in [length, kind] {
        while value >= 0x80 {
            out.push(value as u8 | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }
    [&out, payload].concat()
}

#[test]
fn every_cut_and_every_flipped_bit_of_a_seed_is_safe() {
    for name in [
        "proto_frame",
        "proto_fields",
        "mdns_packet",
        "http_response",
        "wav_stream",
        "https_der",
        "noise_split",
    ] {
        for seed in read(name)
            .unwrap()
            .into_iter()
            .filter(|seed| seed.name != "found")
        {
            for at in 0..seed.data.len() {
                check(name, &seed.data[..at]);
                let mut data = seed.data.clone();
                for bit in 0..8 {
                    data[at] ^= 1 << bit;
                    check(name, &data);
                    data[at] ^= 1 << bit;
                }
            }
        }
    }
}

#[test]
fn varint_bombs_end() {
    for count in 0..32 {
        for last in [0, 1, 0x7f] {
            for fill in [0x80, 0xff] {
                let data = [vec![fill; count], vec![last]].concat();
                check("proto_varint", &data);
                check("proto_fields", &data);
                check("proto_frame", &[&[0][..], &data, &data].concat());
                check("api_raw", &[&[0x0f, 0, 0, 1, 0][..], &data, &data].concat());
            }
        }
    }
}

#[test]
fn a_declared_length_allocates_nothing() {
    for length in (0..64)
        .flat_map(|bit| [(1u64 << bit) - 1, 1 << bit])
        .chain([u64::MAX])
    {
        let data = frame(length, 1, b"short");
        check("proto_frame", &data);
        check("api_raw", &[&[0x0f][..], &data].concat());
        check("proto_fields", &[&[0x0a][..], &data[1..]].concat());
        let size = (length as u32).to_le_bytes();
        for name in [b"data", b"LIST", b"fmt "] {
            let wav = [b"RIFF\xff\xff\xff\xffWAVE", &name[..], &size, &[0; 64]].concat();
            check("wav_stream", &wav);
        }
        for text in [
            format!("Content-Length: {length}\r\n\r\nshort"),
            format!("Transfer-Encoding: chunked\r\n\r\n{length:x}\r\nshort"),
        ] {
            check(
                "http_response",
                format!("HTTP/1.1 200 OK\r\n{text}").as_bytes(),
            );
        }
        let der = [&[0x30, 0x88][..], &length.to_be_bytes(), b"short"].concat();
        check("https_der", &der);
    }
}

#[test]
fn requests_that_multiply_the_answer_keep_the_heap_small() {
    for kind in 0..=140 {
        let stream = frame(0, kind, &[]).repeat(300);
        check("api_deaf", &[&[0x0f][..], &stream].concat());
    }
}

#[test]
fn dns_pointers_never_loop() {
    for target in 0..=u8::MAX {
        for next in [0xc00c_u16, 0xc00e, 0xc010] {
            let mut packet = vec![0; 12];
            packet[5] = 2;
            packet.extend([0xc0, target]);
            packet.extend(next.to_be_bytes());
            packet.extend([1, b'a', 0xc0, 0x0c, 0, 1, 0, 1]);
            check("mdns_packet", &packet);
        }
    }
}
