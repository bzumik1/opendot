use super::*;
use crate::source::Source;

fn text(bytes: &[u8], most: usize, least: usize) -> bool {
    (least..=most).contains(&bytes.len())
        && std::str::from_utf8(bytes).is_ok_and(|text| !text.chars().any(char::is_control))
}

fn reference(data: &[u8]) -> Result<(&[u8], &[u8]), Error> {
    let bad = Err(Error::InvalidPacket);
    if data.len() < 3 || data.len() != usize::from(data[1]) + 3 {
        return bad;
    }
    let sum: u32 = data[..data.len() - 1].iter().map(|&byte| u32::from(byte)).sum();
    if sum as u8 != data[data.len() - 1] {
        return bad;
    }
    if data[0] != 1 {
        return Err(Error::UnknownCommand);
    }
    let body = &data[2..data.len() - 1];
    let first = body.first().map_or(0, |&length| usize::from(length));
    let Some(&second) = body.get(1 + first) else {
        return bad;
    };
    if body.len() != 2 + first + usize::from(second) {
        return bad;
    }
    let (ssid, key) = (&body[1..1 + first], &body[2 + first..]);
    match text(ssid, 32, 1) && text(key, 63, 8) {
        true => Ok((ssid, key)),
        false => bad,
    }
}

pub(in crate::improv) fn encode(command: u8, ssid: &[u8], key: &[u8]) -> Vec<u8> {
    let mut out = vec![command, (ssid.len() + key.len() + 2) as u8, ssid.len() as u8];
    out.extend(ssid);
    out.push(key.len() as u8);
    out.extend(key);
    out.push(out.iter().fold(0, |sum: u8, &byte| sum.wrapping_add(byte)));
    out
}

pub fn settings(data: &[u8]) {
    let mut source = Source::new(data);
    let mode = source.below(8);
    let command = if source.below(8) == 0 { source.byte() } else { 1 };
    let bytes = match mode {
        0 => source.rest().to_vec(),
        _ => {
            let (ssid, key) = (source.block(), source.block());
            let mut bytes = encode(command, &ssid[..ssid.len().min(40)], &key[..key.len().min(70)]);
            if mode < 3 {
                let at = source.below(bytes.len());
                bytes[at] = source.byte();
            }
            if mode == 1 {
                let last = bytes.len() - 1;
                bytes[last] = bytes[..last].iter().fold(0, |sum: u8, &b| sum.wrapping_add(b));
            }
            bytes
        }
    };
    let found = parse(&bytes).map(|settings| (settings.ssid, settings.passphrase));
    assert_eq!(found, reference(&bytes));
    if let Ok((ssid, key)) = found {
        assert_eq!(encode(1, ssid, key), bytes);
    }
}
