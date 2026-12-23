#![cfg(target_os = "linux")]

mod common;

use common::{
    Random, contains, frame,
    phone::{discover, read, uuid},
    wifi,
};
use opendot_peripherals::{
    improv::{
        Error, Session, Settings, State,
        gatt::{Connection, SCAN_RESPONSE, advertisement},
    },
    input::{Action, Button, Event},
};
use std::time::Duration;

const PRESS: Event = Event::Button(Button::Action, Action::Press);
const RELEASE: Event = Event::Button(Button::Action, Action::Release);
const COMMAND: u8 = 13;

fn at(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn opened() -> Session {
    let mut session = Session::default();
    session.input(at(0), PRESS);
    session.input(at(5), RELEASE);
    session
}

fn authorized() -> Session {
    let mut session = opened();
    session.input(at(6), PRESS);
    session.input(at(7), RELEASE);
    assert_eq!(session.poll(at(7)), Some(State::Authorized));
    session
}

type Accepted = Option<(Vec<u8>, Vec<u8>)>;

fn submit(data: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let mut session = authorized();
    let result = session
        .begin(at(8), data)
        .map(|(_, s)| (s.ssid.to_vec(), s.passphrase.to_vec()));
    let expected = match result {
        Ok(_) => State::Provisioning,
        Err(_) => State::Authorized,
    };
    assert_eq!(session.poll(at(8)), Some(expected));
    result
}

fn ask(connection: &mut Connection<'_>, pdu: &[u8]) -> (Vec<Vec<u8>>, Accepted) {
    let mut accepted = None;
    let replies = connection.request(at(8), pdu, |_, s| {
        accepted = Some((s.ssid.to_vec(), s.passphrase.to_vec()));
    });
    (replies, accepted)
}

fn reference(data: &[u8]) -> Accepted {
    let sum = |bytes: &[u8]| bytes.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    let text = |bytes: &[u8]| {
        std::str::from_utf8(bytes).is_ok_and(|text| !text.chars().any(char::is_control))
    };
    let (check, body) = data.split_last()?;
    let (1, len, payload) = (*body.first()?, *body.get(1)?, body.get(2..)?) else {
        return None;
    };
    let ssid = payload.get(1..1 + usize::from(*payload.first()?))?;
    let rest = &payload[1 + ssid.len()..];
    let key = rest.get(1..1 + usize::from(*rest.first()?))?;
    let valid = usize::from(len) == payload.len()
        && *check == sum(body)
        && rest.len() == 1 + key.len()
        && (1..=32).contains(&ssid.len())
        && (8..=63).contains(&key.len())
        && text(ssid)
        && text(key);
    valid.then(|| (ssid.to_vec(), key.to_vec()))
}

#[test]
fn advertisement_and_attributes_carry_the_specified_uuids() {
    let expected = "00467768-6228-2272-4663-277478268000".replace('-', "");
    let shown: String = uuid(0).iter().rev().map(|b| format!("{b:02x}")).collect();
    assert_eq!(shown, expected);
    for state in [State::AuthorizationRequired, State::Authorized] {
        let data = advertisement(state);
        assert_eq!(data[3..5], [17, 7]);
        assert_eq!(data[5..21], uuid(0));
        assert_eq!(data[21..25], [9, 0x16, 0x77, 0x46]);
        assert_eq!(data[25..], [state as u8, 0, 0, 0, 0, 0]);
    }
    assert!(SCAN_RESPONSE.len() <= 31);
    let mut session = authorized();
    let mut connection = Connection::accept(&mut session, at(8)).unwrap();
    let handles = discover(&mut |pdu| ask(&mut connection, pdu).0);
    assert_eq!(handles.command, u16::from(COMMAND));
    let (refused, _) = ask(&mut connection, &read(handles.command));
    assert_eq!(refused, [[1, 10, COMMAND, 0, 2]]);
}

#[test]
fn accepts_every_length_in_range_and_nothing_outside() {
    for ssid in 0..=40 {
        for key in 0..=64 {
            let (name, secret) = (vec![b's'; ssid], vec![b'k'; key]);
            let result = submit(&wifi(&name, &secret));
            if (1..=32).contains(&ssid) && (8..=63).contains(&key) {
                assert!(result == Ok((name, secret)));
            } else {
                assert!(result == Err(Error::InvalidPacket));
            }
        }
    }
}

#[test]
fn every_truncation_extension_and_byte_change_matches_the_reference_parser() {
    let valid = wifi(b"net \"#\\", b"pass word'9");
    for len in 0..valid.len() {
        assert!(submit(&valid[..len]) == Err(Error::InvalidPacket));
    }
    for byte in 0..=255 {
        let extended = [&valid[..], &[byte]].concat();
        assert!(submit(&extended) == Err(Error::InvalidPacket));
    }
    for i in 0..valid.len() {
        for value in 0..=255 {
            let mut data = valid.clone();
            data[i] = value;
            assert!(submit(&data).ok() == reference(&data));
            let end = data.len() - 1;
            data[end] = data[..end].iter().fold(0, |sum, b| sum.wrapping_add(*b));
            assert!(submit(&data).ok() == reference(&data));
        }
    }
}

#[test]
fn random_frames_match_the_reference_parser() {
    let mut random = Random::new(0x1337);
    let mut accepted = 0;
    for round in 0..60_000 {
        let data = match round % 3 {
            0 => random.bytes(120),
            1 => {
                let payload = random.bytes(110);
                frame(1, &payload)
            }
            _ => {
                let mut text = |low: usize, high: usize| -> Vec<u8> {
                    let len = low + random.below(high - low + 1);
                    (0..len).map(|_| b' ' + random.below(96) as u8).collect()
                };
                wifi(&text(1, 34), &text(7, 64))
            }
        };
        let result = submit(&data).ok();
        accepted += usize::from(result.is_some());
        assert!(result == reference(&data));
    }
    assert!(accepted > 1_000);
}

#[test]
fn injection_attempts_are_rejected_or_kept_as_plain_bytes() {
    for bad in [
        "a\nnetwork={",
        "a\r\nb",
        "a\0b",
        "a\tb",
        "a\u{7f}b",
        "a\u{85}b",
        "\u{1b}[2J",
    ] {
        assert!(submit(&wifi(bad.as_bytes(), b"password")) == Err(Error::InvalidPacket));
        let key = format!("password{bad}");
        assert!(submit(&wifi(b"lab", key.as_bytes())) == Err(Error::InvalidPacket));
    }
    for bad in [
        &b"\xff\xfe"[..],
        b"\xc0\xaf",
        b"\xed\xa0\x80",
        b"ab\xe2\x82",
    ] {
        assert!(submit(&wifi(bad, b"password")) == Err(Error::InvalidPacket));
        let key = [b"password", bad].concat();
        assert!(submit(&wifi(b"lab", &key)) == Err(Error::InvalidPacket));
    }
    for odd in [
        "a\"\\ #}",
        "P\"${IFS}`id`",
        "$(reboot);",
        "'; rm -rf",
        "%s%n%x",
        "\u{17e}lu\u{165}",
    ] {
        let key = format!("{odd}-padding");
        let result = submit(&wifi(odd.as_bytes(), key.as_bytes()));
        assert!(result == Ok((odd.into(), key.into())));
    }
}

#[test]
fn commands_other_than_wifi_settings_are_unknown() {
    for command in (0..=255).filter(|&c| c != 1) {
        for payload in [&[][..], &[0], b"\x03lab\x08password"] {
            assert!(submit(&frame(command, payload)) == Err(Error::UnknownCommand));
        }
        let mut data = frame(command, &[]);
        data[2] ^= 0x80;
        assert!(submit(&data) == Err(Error::InvalidPacket));
    }
}

fn hostile(random: &mut Random, valid: &[u8]) -> Vec<u8> {
    const OPS: [u8; 16] = [
        2, 4, 6, 8, 10, 12, 14, 16, 0x12, 0x16, 0x18, 0x1d, 0x1e, 0x52, 0xd2, 0xff,
    ];
    match random.below(4) {
        0 => random.bytes(300),
        1 => {
            let op = OPS[random.below(OPS.len())];
            let mut pdu = vec![op, random.below(24) as u8, 0];
            pdu.extend(random.bytes(24));
            pdu
        }
        2 => {
            let mut pdu = [&[0x12, COMMAND, 0], valid].concat();
            let i = 3 + random.below(valid.len());
            pdu[i] ^= 1 << random.below(8);
            pdu
        }
        _ => {
            let mut pdu = vec![0x16, COMMAND, 0, random.below(40) as u8, 0];
            pdu.extend(random.bytes(18));
            pdu
        }
    }
}

#[test]
fn hostile_clients_never_start_provisioning_before_authorization() {
    let mut random = Random::new(1);
    let valid = wifi(b"lab", b"hunter2 hunter2");
    for _ in 0..200 {
        let mut session = opened();
        let mut connection = Connection::accept(&mut session, at(8)).unwrap();
        for _ in 0..200 {
            let pdu = hostile(&mut random, &valid);
            let (replies, accepted) = ask(&mut connection, &pdu);
            assert!(accepted.is_none());
            assert!(replies.iter().all(|reply| reply.len() <= 247));
            assert_eq!(connection.state(), Some(State::AuthorizationRequired));
        }
        let (replies, accepted) = ask(&mut connection, &[&[0x12, COMMAND, 0], &valid[..]].concat());
        assert!(accepted.is_none());
        assert!(!replies.is_empty());
    }
}

#[test]
fn hostile_authorized_clients_only_start_with_a_valid_frame() {
    let mut random = Random::new(2);
    let valid = wifi(b"lab", b"hunter2 hunter2");
    for _ in 0..200 {
        let mut session = authorized();
        let mut connection = Connection::accept(&mut session, at(8)).unwrap();
        for _ in 0..200 {
            let pdu = hostile(&mut random, &valid);
            let (replies, accepted) = ask(&mut connection, &pdu);
            for reply in &replies {
                assert!(reply.len() <= 247);
                assert!(!contains(reply, b"hunter2") || reply[0] == 0x17);
            }
            assert!(accepted.is_none());
            assert_eq!(connection.state(), Some(State::Authorized));
        }
    }
}

#[test]
fn credentials_can_never_be_read_back() {
    let mut session = authorized();
    let mut connection = Connection::accept(&mut session, at(8)).unwrap();
    ask(&mut connection, &[2, 247, 0]);
    let valid = wifi(b"private-ssid", b"hunter2 hunter2");
    let (_, accepted) = ask(&mut connection, &[&[0x12, COMMAND, 0], &valid[..]].concat());
    assert!(accepted.is_some());
    let mut shown = Vec::new();
    for handle in 0..=30 {
        shown.extend(ask(&mut connection, &read(handle)).0.concat());
        for op in [4, 8, 16] {
            for kind in [[0, 0x28], [3, 0x28], [2, 0x29]] {
                let pdu = [&[op, 1, 0, 255, 255], &kind[..]].concat();
                shown.extend(ask(&mut connection, &pdu).0.concat());
            }
        }
    }
    assert!(!contains(&shown, b"private-ssid"));
    assert!(!contains(&shown, b"hunter2"));
}

trait DebugProbe<Marker> {
    fn absent() {}
}

struct Printable;

impl<T: ?Sized> DebugProbe<()> for T {}
impl<T: ?Sized + std::fmt::Debug> DebugProbe<Printable> for T {}

struct DisplayMarker;

trait DisplayProbe<Marker> {
    fn absent() {}
}

impl<T: ?Sized> DisplayProbe<()> for T {}
impl<T: ?Sized + std::fmt::Display> DisplayProbe<DisplayMarker> for T {}

#[test]
fn settings_can_not_be_formatted() {
    <Settings<'static> as DebugProbe<_>>::absent();
    <Settings<'static> as DisplayProbe<_>>::absent();
}
