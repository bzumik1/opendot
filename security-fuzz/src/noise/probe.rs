use super::*;
use crate::source::{Source, cuts};
use base64::Engine;

const MAC: &str = "02:00:00:00:00:01";
const NAME: &str = "opendot-fuzz";
const LIMIT: usize = 1024;

fn mac() -> Mac {
    Mac::parse(MAC).expect("the test MAC parses")
}

fn key(seed: u8) -> NoiseKey {
    let encoded = base64::engine::general_purpose::STANDARD.encode([seed.max(1); 32]);
    NoiseKey::parse(&format!("{MAC} {encoded}\n"), &mac()).expect("the test key parses")
}

pub fn split(data: &[u8]) {
    let mut source = Source::new(data);
    let limit = usize::from(source.u16());
    let mut buffer = source.rest().to_vec();
    for _ in 0..=data.len() {
        let before = buffer.clone();
        match split_frame(&mut buffer, limit) {
            Ok(Some(frame)) => {
                assert!(frame.len() <= limit);
                let encoded = encode_frame(&frame);
                assert_eq!([encoded, buffer.clone()].concat(), before);
            }
            Ok(None) => {
                assert_eq!(buffer, before);
                assert!(buffer.len() < limit + 3);
                return;
            }
            Err(_) => return,
        }
    }
    panic!("the splitter does not make progress");
}

pub fn key_file(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let accepted = NoiseKey::parse(&text, &mac()).is_ok();
    if accepted {
        assert!(text.trim().starts_with(MAC));
        assert!(NoiseKey::parse(&text, &Mac::parse("02:00:00:00:00:02").unwrap()).is_err());
    }
}

pub fn unauthenticated(data: &[u8]) {
    let key = key(7);
    let mac = mac();
    let mut session = Session::new(&key, NAME, &mac);
    let mut buffer = Vec::new();
    let mut source = Source::new(data);
    while !source.is_empty() {
        buffer.extend_from_slice(source.block());
        loop {
            let step = match session.take_frame(&mut buffer, LIMIT) {
                Ok(None) => break,
                Ok(Some(frame)) => session.step(&frame),
                Err(rejected) => Err(rejected),
            };
            assert!(!session.ready(), "a stranger finished the handshake");
            match step {
                Ok(Step::Reply(_)) => {}
                Ok(Step::Message(..)) => panic!("a stranger delivered a message"),
                Err(rejected) => {
                    assert!(rejected.reply.len() < 256);
                    return;
                }
            }
        }
        assert!(buffer.len() <= MAX_HANDSHAKE_FRAME + 3);
    }
}

fn establish<'a>(
    key: &'a NoiseKey,
    mac: &'a Mac,
) -> (Session<'a>, snow::TransportState) {
    let mut session = Session::new(key, NAME, mac);
    let encoded = base64::engine::general_purpose::STANDARD.encode([7; 32]);
    let secret: [u8; 32] = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap()
        .try_into()
        .unwrap();
    let mut client = snow::Builder::new(PATTERN.parse().unwrap())
        .psk(0, &secret)
        .unwrap()
        .prologue(PROLOGUE)
        .unwrap()
        .build_initiator()
        .unwrap();
    assert!(matches!(session.step(&[]), Ok(Step::Reply(_))));
    let mut opening = [0; 96];
    let length = client.write_message(&[], &mut opening).unwrap();
    let Ok(Step::Reply(reply)) = session.step(&[&[HANDSHAKE_OK], &opening[..length]].concat())
    else {
        panic!("the right key was refused");
    };
    assert_eq!(reply[3], HANDSHAKE_OK);
    client.read_message(&reply[4..], &mut [0; 96]).unwrap();
    assert!(session.ready());
    (session, client.into_transport_mode().unwrap())
}

pub fn transport(data: &[u8]) {
    let (key, mac) = (key(7), mac());
    let (mut session, mut client) = establish(&key, &mac);
    let mut source = Source::new(data);
    let mut wire = Vec::new();
    let mut sent = std::collections::VecDeque::new();
    let mut spoiled = false;
    for _ in 0..16 {
        if source.is_empty() {
            break;
        }
        let action = source.byte();
        let plain = match action % 4 {
            0 => {
                let kind = source.u16();
                let payload = source.block();
                let mut plain = kind.to_be_bytes().to_vec();
                plain.extend((payload.len() as u16).to_be_bytes());
                plain.extend(payload);
                sent.push_back((u32::from(kind), payload.to_vec()));
                plain
            }
            _ => source.block().to_vec(),
        };
        let mut sealed = vec![0; plain.len() + TAG_LEN];
        let length = client.write_message(&plain, &mut sealed).unwrap();
        sealed.truncate(length);
        if action & 0x80 != 0 {
            let at = source.below(sealed.len());
            sealed[at] ^= source.byte().max(1);
            spoiled = true;
        }
        if !action.is_multiple_of(4) {
            spoiled = true;
        }
        wire.extend(encode_frame(&sealed));
    }
    let mut buffer = Vec::new();
    let cut = cuts(wire.len(), data.first().copied().unwrap_or(0))[3];
    for part in [&wire[..cut], &wire[cut..]] {
        buffer.extend_from_slice(part);
        loop {
            let step = match session.take_frame(&mut buffer, LIMIT) {
                Ok(None) => break,
                Ok(Some(frame)) => session.step(&frame),
                Err(rejected) => Err(rejected),
            };
            match step {
                Ok(Step::Message(kind, payload)) => {
                    if !spoiled {
                        assert_eq!(sent.pop_front(), Some((kind, payload)));
                    }
                }
                Ok(Step::Reply(_)) => panic!("a reply after the handshake"),
                Err(_) => {
                    assert!(spoiled, "a good frame was refused");
                    return;
                }
            }
        }
    }
    if !spoiled {
        assert!(sent.is_empty());
    }
    let kind = u32::from(source.u16());
    let sealed = session.seal(kind, data.get(..200).unwrap_or(data)).unwrap();
    let mut opened = vec![0; sealed.len()];
    let length = client.read_message(&sealed[3..], &mut opened).unwrap();
    assert_eq!(opened[..2], (kind as u16).to_be_bytes());
    assert_eq!(length, data.len().min(200) + DATA_HEADER_LEN);
}

pub fn initiator(data: &[u8]) {
    let key = key(7);
    let (initiator, opening) = Initiator::new(&key).unwrap();
    assert!(!opening.is_empty());
    assert!(initiator.finish(data).is_err(), "a stranger answered");
}
