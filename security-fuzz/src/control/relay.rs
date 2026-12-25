use crate::{control::serve::pieces, scratch::Scratch, source::Source};
use bootctl_ubi::control::{
    relay,
    wire::{MALFORMED, MAX_LINE, MAX_REQUEST, Reply},
};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::net::UnixListener,
    thread,
    time::Duration,
};

const REQUESTS: [usize; 7] = [
    0,
    1,
    MAX_REQUEST - 1,
    MAX_REQUEST,
    MAX_REQUEST + 1,
    0,
    MAX_REQUEST + 4096,
];

struct Failing(usize);

impl Read for Failing {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.0 == 0 {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        let count = self.0.min(buffer.len());
        buffer[..count].fill(b'x');
        self.0 -= count;
        Ok(count)
    }
}

fn expected(reply: &[u8]) -> Option<Vec<u8>> {
    let end = reply.iter().position(|b| *b == b'\n')?;
    if end > MAX_LINE {
        return None;
    }
    let line = &reply[..=end];
    let body = std::str::from_utf8(&reply[..end]).ok()?;
    let reason = |text: &str| {
        !text.is_empty()
            && text.chars().count() <= 160
            && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let canonical = body == "ok"
        || body
            .strip_prefix("ok ")
            .is_some_and(|text| !text.is_empty())
        || body.strip_prefix("refused ").is_some_and(reason)
        || body.strip_prefix("uncertain ").is_some_and(reason);
    canonical.then(|| line.to_vec())
}

fn input(source: &mut Source) {
    let length = source.pick(&REQUESTS);
    let read = relay::input(io::repeat(b'x').take(length as u64));
    match read {
        Ok(data) => {
            assert!(length <= MAX_REQUEST);
            assert_eq!(data.len(), length);
        }
        Err(e) => {
            assert!(length > MAX_REQUEST);
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        }
    }
    let broken = relay::input(Failing(source.below(64)));
    assert!(broken.is_err(), "a failing reader gave a request");
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    input(&mut source);
    let mode = source.below(4);
    let seed = source.byte();
    let request = source.block().to_vec();
    let reply = source.rest();
    let scratch = Scratch::new().unwrap();
    let socket = scratch.path().join("s");
    let broken = relay::answer(&socket, Err(io::ErrorKind::InvalidData.into()));
    assert_eq!(broken, Reply::refused(MALFORMED));
    let reason = String::from_utf8_lossy(&request).into_owned();
    for reply in [Reply::Refused(reason.clone()), Reply::Uncertain(reason)] {
        let line = reply.line().into_bytes();
        assert_eq!(
            expected(&line),
            Some(line),
            "a reply was written that the relay would not pass on"
        );
    }
    match mode {
        0 => {
            let unavailable = relay::relay(&socket, &request, Duration::from_secs(5));
            assert_eq!(unavailable, Reply::refused("control-unavailable"));
        }
        1 => {
            fs::write(&socket, b"not a socket").unwrap();
            let unavailable = relay::answer(&socket, Ok(request));
            assert_eq!(unavailable, Reply::refused("control-unavailable"));
        }
        _ => {
            let listener = UnixListener::bind(&socket).unwrap();
            let sent = reply.to_vec();
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut received = Vec::new();
                stream.read_to_end(&mut received).unwrap();
                for piece in pieces(&sent, seed) {
                    if stream.write_all(piece).is_err() {
                        break;
                    }
                }
                received
            });
            let got = relay::relay(&socket, &request, Duration::from_secs(5));
            let received = server.join().unwrap();
            assert_eq!(received, request, "the request did not arrive whole");
            match expected(reply) {
                Some(line) => {
                    assert_eq!(
                        got.line().as_bytes(),
                        &line[..],
                        "a canonical reply changed"
                    );
                    assert!(Reply::parse(&got.line()).is_some_and(|parsed| parsed == got));
                }
                None => assert_eq!(got, Reply::uncertain("control-lost")),
            }
        }
    }
}
