use super::*;
use crate::source::Source;

fn length(pdu: &[u8], reply: &[u8], entry: usize, start: usize) {
    let (first, last) = (
        u16::from_le_bytes([pdu[1], pdu[2]]),
        u16::from_le_bytes([pdu[3], pdu[4]]),
    );
    let body = &reply[start..];
    assert!(!body.is_empty() && body.len().is_multiple_of(entry));
    let handles: Vec<_> = body
        .chunks(entry)
        .map(|entry| u16::from_le_bytes([entry[0], entry[1]]))
        .collect();
    assert!(handles.is_sorted_by(|a, b| a < b));
    assert!(handles.iter().all(|handle| (first..=last).contains(handle)));
    assert!(handles.iter().all(|handle| (1..=18).contains(handle)));
}

pub fn requests(data: &[u8]) {
    let mut source = Source::new(data);
    let mtu = source.below(300);
    let value = source.block();
    let pdu = match source.below(4) {
        0 => source.rest().to_vec(),
        _ => {
            let mut pdu = vec![source.pick(&[4, 6, 8, 16])];
            for _ in 0..2 {
                let handle = match source.below(4) {
                    0 => source.u16(),
                    _ => u16::from(source.byte() % 20),
                };
                pdu.extend(handle.to_le_bytes());
            }
            match source.below(4) {
                0 => pdu.extend(source.block()),
                1 => pdu.extend(IMPROV_SERVICE),
                _ => pdu.extend(source.pick(&[0x2800u16, 0x2801, 0x2803, 0x2902, 0x2a00]).to_le_bytes()),
            }
            if source.below(4) == 0 {
                pdu.extend(source.pick(&[&IMPROV_SERVICE[..], &[0, 0x18], &[1, 0x18]]));
            }
            if pdu[0] == 4 {
                pdu.truncate(5);
            }
            pdu
        }
    };
    let reply = discover(&pdu, mtu, |handle| match handle {
        13 => None,
        7 | 10 | 15 => Some(value.to_vec()),
        _ => fixed(handle),
    });
    assert!(reply.len() <= mtu.max(23));
    match reply[0] {
        1 => {
            assert_eq!(reply.len(), 5);
            assert_eq!(reply[1], pdu.first().copied().unwrap_or(0));
            assert!(matches!(reply[4], 1 | 2 | 4 | 6 | 10 | 16));
        }
        5 => {
            assert_eq!(pdu[0], 4);
            length(&pdu, &reply, if reply[1] == 1 { 4 } else { 18 }, 2);
        }
        7 => {
            assert_eq!(pdu[0], 6);
            length(&pdu, &reply, 4, 1);
        }
        9 | 17 => {
            assert_eq!(pdu[0] + 1, reply[0]);
            assert!(reply[1] >= 2);
            length(&pdu, &reply, usize::from(reply[1]), 2);
        }
        other => panic!("unexpected reply {other}"),
    }
}
