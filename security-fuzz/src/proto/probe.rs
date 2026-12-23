use super::*;
use crate::source::{Source, cuts};

const LONGEST_HEADER: usize = 1 + 10 + 10;

pub fn frame(data: &[u8]) {
    let whole = parse_frame(data);
    for cut in cuts(data.len(), data.first().copied().unwrap_or(0)) {
        match (parse_frame(&data[..cut]), &whole) {
            (Ok(None), _) => {}
            (part, whole) => assert_eq!(&part, whole, "a prefix changed the answer"),
        }
    }
    match whole {
        Ok(Some((frame, used))) => {
            assert!(used <= data.len());
            assert!(frame.payload.len() <= MAX_PAYLOAD);
            assert!(data[..used].ends_with(&frame.payload));
            let encoded = encode_frame(frame.kind, &frame.payload);
            assert!(encoded.len() <= used);
            let length = encoded.len();
            assert_eq!(parse_frame(&encoded), Ok(Some((frame, length))));
        }
        Ok(None) => assert!(data.len() < MAX_PAYLOAD + LONGEST_HEADER),
        Err(_) => {}
    }
}

pub fn fields(data: &[u8]) {
    let mut read = 0;
    let mut failed = false;
    for field in Fields::new(data) {
        assert!(!failed, "the walk went on after an error");
        match field {
            Ok((_, value)) => {
                read += 1;
                if let Value::Bytes(bytes) = value {
                    assert!(bytes.len() < data.len());
                }
            }
            Err(_) => failed = true,
        }
    }
    assert!(read <= data.len());
}

enum Item<'a> {
    Uint(u32, u64),
    Bytes(u32, &'a [u8]),
    Fixed(u32, u32),
}

pub fn round_trip(data: &[u8]) {
    let mut source = Source::new(data);
    let kind = source.u32();
    let mut message = Message::default();
    let mut items = Vec::new();
    while !source.is_empty() && items.len() < 64 {
        let field = 1 + source.below(2048) as u32;
        match source.byte() % 3 {
            0 => {
                let value = source.number();
                message = message.uint(field, value);
                if value != 0 {
                    items.push(Item::Uint(field, value));
                }
            }
            1 => {
                let value = source.block();
                message = message.bytes(field, value);
                if !value.is_empty() {
                    items.push(Item::Bytes(field, value));
                }
            }
            _ => {
                let value = source.u32();
                message = message.fixed32(field, value);
                if value != 0 {
                    items.push(Item::Fixed(field, value));
                }
            }
        }
    }
    let payload = message.into_bytes();
    let mut fields = Fields::new(&payload);
    for item in &items {
        let expected = match *item {
            Item::Uint(field, value) => (field, Value::Varint(value)),
            Item::Bytes(field, value) => (field, Value::Bytes(value)),
            Item::Fixed(field, value) => (field, Value::Fixed32(value)),
        };
        assert_eq!(fields.next(), Some(Ok(expected)));
    }
    assert_eq!(fields.next(), None);
    let encoded = encode_frame(kind, &payload);
    let parsed = parse_frame(&encoded);
    if payload.len() <= MAX_PAYLOAD {
        let length = encoded.len();
        assert_eq!(parsed, Ok(Some((Frame { kind, payload }, length))));
    } else {
        assert!(parsed.is_err());
    }
}

pub fn varint(data: &[u8]) {
    match get_varint(data) {
        Ok(Some((value, used))) => {
            assert!((1..=10).contains(&used));
            assert!(data[..used - 1].iter().all(|b| b & 0x80 != 0));
            assert!(data[used - 1] & 0x80 == 0);
            let mut shortest = Vec::new();
            put_varint(&mut shortest, value);
            assert!(shortest.len() <= used);
            let length = shortest.len();
            assert_eq!(get_varint(&shortest), Ok(Some((value, length))));
        }
        Ok(None) => assert!(data.len() < 10),
        Err(_) => assert!(data.len() >= 10),
    }
}
