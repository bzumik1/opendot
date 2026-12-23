use super::*;
use crate::{
    common::{device_key, identity},
    scratch::Scratch,
    source::Source,
};
use std::{
    os::unix::net::UnixListener,
    sync::mpsc::{Sender, channel},
    thread,
};

struct Peer {
    link: Link,
    answers: Sender<Vec<u8>>,
    _place: Scratch,
}

impl Peer {
    fn new() -> Self {
        let place = Scratch::new().expect("a scratch directory");
        let socket = place.path().join("socket");
        let listener = UnixListener::bind(&socket).expect("a local socket");
        let (answers, waiting) = channel::<Vec<u8>>();
        thread::spawn(move || {
            for answer in waiting {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let _ = stream.read_to_end(&mut Vec::new());
                let _ = stream.write_all(&answer);
            }
        });
        Self {
            link: Link::new(Transport::Simulation(socket), Duration::from_secs(20))
                .expect("a local link"),
            answers,
            _place: place,
        }
    }
}

thread_local! {
    static PEER: Peer = Peer::new();
}

fn first_line(answer: &[u8]) -> Option<&str> {
    let end = answer.iter().position(|b| *b == b'\n')?;
    if end as u64 >= MAX_LINE {
        return None;
    }
    std::str::from_utf8(&answer[..end]).ok()
}

fn canonical(body: &str) -> Option<u32> {
    let digits = !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit());
    let seq: u64 = body.parse().ok().filter(|_| digits && !body.starts_with('0'))?;
    u32::try_from(seq).ok().filter(|seq| *seq != u32::MAX)
}

fn agrees<T>(result: &Result<T, LinkError>, line: Option<&str>, good: impl Fn(&str) -> bool) {
    let body = line.and_then(|line| match line {
        "ok" => Some(""),
        line => line.strip_prefix("ok "),
    });
    assert_eq!(
        result.is_ok(),
        body.is_some_and(good),
        "an answer was read differently: {line:?}"
    );
    if let Err(LinkError::Refused(reason) | LinkError::Uncertain(reason)) = result {
        assert!(reason.len() <= 96 && reason.bytes().all(|b| b.is_ascii_graphic()));
    }
}

pub fn answers(data: &[u8]) {
    let mut source = Source::new(data);
    let verb = source.byte() % 6;
    let answer = match source.byte() % 8 {
        0 => format!("ok {}\n", source.number()).into_bytes(),
        1 => format!("ok {}\n", hex(&[source.byte(); SIGNED_STATEMENT_BYTES])).into_bytes(),
        2 => [b"refused ", source.rest(), b"\n"].concat(),
        3 => [b"uncertain ", source.rest(), b"\n"].concat(),
        4 => [b"ok ", source.rest(), b"\n"].concat(),
        5 => source
            .text(&["ok", " ", "\n", "refused", "uncertain", "okay", "0", "\r", "+1"])
            .into_bytes(),
        6 => {
            let mut long = b"ok ".to_vec();
            long.resize(1000 + source.below(48), b'1');
            long.push(b'\n');
            long
        }
        _ => source.rest().to_vec(),
    };
    let line = first_line(&answer);
    PEER.with(|peer| {
        peer.answers.send(answer.clone()).expect("the peer runs");
        let build = identity([7; 8]);
        let link = &peer.link;
        match verb {
            0 => agrees(&link.statement(&[1; 32]), line, |body| {
                body.len() == 2 * SIGNED_STATEMENT_BYTES
                    && body
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            }),
            1 => {
                let result = link.retained(&[2; 16], Slot::B, &build);
                agrees(&result, line, |body| canonical(body).is_some());
                if let Ok(seq) = result {
                    assert_eq!(line, Some(format!("ok {seq}").as_str()));
                }
            }
            2 => agrees(&link.reboot(&[3; 16]), line, |_| true),
            3 => agrees(&link.confirm(&[4; SIGNATURE_BYTES]), line, |_| true),
            4 => agrees(&link.approve(&[b'x'; 300]), line, |_| true),
            _ => {
                let order = Order {
                    device: device_key(1).verifying_key().to_bytes(),
                    from_boot: [5; 16],
                    slot: Slot::A,
                    seq: 7,
                    build,
                };
                agrees(&link.try_slot(&order, false), line, |_| true);
            }
        }
    });
}
