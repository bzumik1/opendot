use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use super::wire::{MALFORMED, MAX_LINE, MAX_REQUEST, Reply};

pub const WRITE_LIMIT: Duration = Duration::from_secs(10);
pub const REPLY_LIMIT: Duration = Duration::from_secs(280);

pub fn input(reader: impl Read) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    reader.take(MAX_REQUEST as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_REQUEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

fn lost() -> Reply {
    Reply::uncertain("control-lost")
}

fn reply_line(stream: &mut UnixStream, limit: Duration) -> Option<Vec<u8>> {
    let end = Instant::now() + limit;
    let mut line = Vec::new();
    let mut byte = [0; 1];
    while line.len() <= MAX_LINE {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut byte) {
            Ok(1) => {
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    return Some(line);
                }
            }
            Ok(_) => return None,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    None
}

pub fn relay(socket: &Path, request: &[u8], limit: Duration) -> Reply {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return Reply::refused("control-unavailable");
    };
    if stream.set_write_timeout(Some(WRITE_LIMIT)).is_err() {
        return Reply::refused("control-unavailable");
    }
    if stream.write_all(request).is_err() {
        return Reply::refused("control-unavailable");
    }
    if stream.shutdown(Shutdown::Write).is_err() {
        return lost();
    }
    let Some(line) = reply_line(&mut stream, limit) else {
        return lost();
    };
    let reply = std::str::from_utf8(&line).ok().and_then(Reply::parse);
    match reply {
        Some(Reply::Refused(r) | Reply::Uncertain(r)) if r.is_empty() => lost(),
        Some(reply) if reply.line().as_bytes() == line => reply,
        _ => lost(),
    }
}

pub fn answer(socket: &Path, request: io::Result<Vec<u8>>) -> Reply {
    match request {
        Ok(data) => relay(socket, &data, REPLY_LIMIT),
        Err(_) => Reply::refused(MALFORMED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::thread;

    fn socket(name: &str) -> (PathBuf, UnixListener) {
        let dir = std::env::temp_dir().join(format!("relay-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        (path, listener)
    }

    fn serve_once(listener: UnixListener, answer: Vec<u8>) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            stream.read_to_end(&mut got).unwrap();
            let _ = stream.write_all(&answer);
            got
        })
    }

    fn ask(name: &str, answer: &[u8]) -> (String, Vec<u8>) {
        let (path, listener) = socket(name);
        let server = serve_once(listener, answer.to_vec());
        let reply = relay(&path, b"reach x\n", Duration::from_secs(5));
        (reply.line(), server.join().unwrap())
    }

    #[test]
    fn the_request_is_sent_whole_and_the_reply_passed_on() {
        assert_eq!(
            ask("ok", b"ok 12\n"),
            ("ok 12\n".to_owned(), b"reach x\n".to_vec())
        );
        assert_eq!(ask("bare", b"ok\n").0, "ok\n");
        assert_eq!(ask("no", b"refused busy\n").0, "refused busy\n");
        assert_eq!(
            ask("maybe", b"uncertain restart\n").0,
            "uncertain restart\n"
        );
    }

    #[test]
    fn a_missing_daemon_is_a_refusal_and_a_silent_one_is_uncertain() {
        let dir = std::env::temp_dir().join(format!("relay-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let reply = relay(&dir.join("sock"), b"x\n", Duration::from_secs(1));
        assert_eq!(reply.line(), "refused control-unavailable\n");
        let (path, listener) = socket("silent");
        let hold = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            stream.read_to_end(&mut got).unwrap();
            thread::sleep(Duration::from_secs(2));
        });
        let began = Instant::now();
        let reply = relay(&path, b"x\n", Duration::from_millis(300));
        assert_eq!(reply.line(), "uncertain control-lost\n");
        assert!(began.elapsed() < Duration::from_secs(2));
        hold.join().unwrap();
    }

    #[test]
    fn garbage_replies_are_uncertain() {
        let long = format!("ok {}\n", "a".repeat(MAX_LINE));
        for (name, answer) in [
            ("none", b"".as_slice()),
            ("cut", b"ok 12"),
            ("word", b"fine\n"),
            ("empty", b"refused \n"),
            ("space", b"refused a b\n"),
            ("long", long.as_bytes()),
            ("crlf", b"ok\r\n"),
            ("binary", b"ok \xff\n"),
        ] {
            assert_eq!(
                ask(name, answer).0,
                "uncertain control-lost\n",
                "{answer:?}"
            );
        }
    }

    #[test]
    fn input_is_bounded() {
        assert_eq!(input(&b"abc"[..]).unwrap(), b"abc");
        assert!(input(std::io::repeat(b'a')).is_err());
        assert_eq!(
            answer(
                Path::new("/nonexistent"),
                Err(io::ErrorKind::InvalidData.into())
            )
            .line(),
            "refused malformed\n"
        );
    }
}
