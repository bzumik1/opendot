use crate::source::{Source, cuts};
use bootctl_ubi::control::{serve, wire::MAX_REQUEST};
use std::{
    io::{self, Write},
    os::unix::net::UnixStream,
    sync::mpsc,
    thread,
    time::Duration,
};

pub fn pieces(data: &[u8], seed: u8) -> Vec<&[u8]> {
    let mut marks = cuts(data.len(), seed)
        .map(|mark| mark.min(data.len()))
        .to_vec();
    marks.push(data.len());
    marks.sort_unstable();
    marks.dedup();
    let mut out = Vec::new();
    let mut from = 0;
    for mark in marks {
        out.push(&data[from..mark]);
        from = mark;
    }
    out
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let mode = source.below(4);
    let seed = source.byte();
    let fill = source.byte();
    let delta = source.pick(&[-1isize, 0, 1, 4096, -4096, 0]);
    let sized = source.bool();
    let body = if sized {
        let length = MAX_REQUEST.saturating_add_signed(delta);
        vec![fill; length]
    } else {
        source.rest().to_vec()
    };
    let (mut reader, mut writer) = UnixStream::pair().unwrap();
    let (release, hold) = mpsc::channel::<()>();
    let sent = body.clone();
    let sender = thread::spawn(move || {
        for piece in pieces(&sent, seed) {
            if writer.write_all(piece).is_err() {
                return;
            }
        }
        if mode == 2 {
            let _ = hold.recv();
        }
    });
    let limit = match mode {
        0 | 1 => Duration::from_secs(5),
        2 => Duration::from_millis(2),
        _ => Duration::ZERO,
    };
    let result = serve::read_request(&mut reader, limit);
    match (mode, &result) {
        (3, Err(e)) => assert_eq!(e.kind(), io::ErrorKind::TimedOut),
        (3, Ok(_)) => panic!("a zero limit read a request"),
        (2, Ok(_)) => panic!("a silent peer was read to its end"),
        (2, Err(e)) if body.len() > MAX_REQUEST => {
            assert!(matches!(
                e.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::TimedOut
            ));
        }
        (2, Err(e)) => assert_eq!(e.kind(), io::ErrorKind::TimedOut),
        (_, Ok(read)) => {
            assert!(body.len() <= MAX_REQUEST, "an oversize request was read");
            assert_eq!(read, &body, "the cuts changed the request");
        }
        (_, Err(e)) => {
            assert!(
                body.len() > MAX_REQUEST,
                "a request within the bound failed"
            );
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        }
    }
    let _ = release.send(());
    drop(reader);
    sender.join().unwrap();
}
