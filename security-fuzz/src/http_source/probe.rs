use super::*;
use crate::source::Source;
use std::{net::Shutdown, os::unix::net::UnixStream};

const LONGEST_FEED: usize = 64 * 1024;

fn feed(response: &[u8]) -> Wire {
    let response = &response[..response.len().min(LONGEST_FEED)];
    let (mut server, client) = UnixStream::pair().expect("a socket pair");
    server.write_all(response).expect("the response fits");
    server.shutdown(Shutdown::Write).expect("an open socket");
    client
        .set_read_timeout(Some(READ_SLICE))
        .expect("a valid timeout");
    Wire {
        stream: Transport::Plain(TcpStream::from(OwnedFd::from(client))),
        cancel: Arc::new(AtomicBool::new(false)),
        stall: Duration::from_secs(60),
        deadline: None,
        deadline_kind: Refusal::ResponseTimeout,
        buffer: Box::new([0; 1024]),
        start: 0,
        end: 0,
    }
}

fn next_line<'a>(rest: &mut &'a [u8]) -> Option<&'a str> {
    let end = rest.iter().position(|b| *b == b'\n')?;
    let line = &rest[..end];
    *rest = &rest[end + 1..];
    std::str::from_utf8(line.strip_suffix(b"\r").unwrap_or(line)).ok()
}

fn number(text: &str, radix: u32) -> Option<u64> {
    let digits = !text.is_empty() && text.chars().all(|c| c.is_digit(radix));
    digits.then(|| u64::from_str_radix(text, radix).ok())?
}

fn token(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

struct Expected {
    body: Vec<u8>,
    complete: bool,
}

fn strict(mut rest: &[u8]) -> Option<Expected> {
    let status = next_line(&mut rest)?;
    let version = status.get(..8)?;
    let code = status.get(8..12)?;
    if !["HTTP/1.0", "HTTP/1.1"].contains(&version) || code != " 200" {
        return None;
    }
    if !matches!(status.as_bytes().get(12), None | Some(b' ')) {
        return None;
    }
    let mut length = None;
    let mut chunked = false;
    loop {
        let line = next_line(&mut rest)?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        if !token(name) {
            return None;
        }
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                let found = number(value.trim(), 10)?;
                if length.replace(found).is_some_and(|known| known != found) {
                    return None;
                }
            }
            "transfer-encoding" => {
                if !value.trim().eq_ignore_ascii_case("chunked") {
                    return None;
                }
                chunked = true;
            }
            _ => {}
        }
    }
    let Some(length) = length else {
        return Some(if chunked {
            strict_chunks(rest)
        } else {
            Expected {
                body: rest.to_vec(),
                complete: true,
            }
        });
    };
    let have = usize::try_from(length).unwrap_or(usize::MAX).min(rest.len());
    (!chunked).then(|| Expected {
        body: rest[..have].to_vec(),
        complete: have as u64 == length,
    })
}

fn strict_chunks(mut rest: &[u8]) -> Expected {
    let mut body = Vec::new();
    let mut complete = false;
    while let Some(line) = next_line(&mut rest).filter(|line| line.len() <= MAX_CHUNK_LINE_BYTES) {
        let size = line.split(';').next().unwrap_or_default().trim();
        let Some(size) = number(size, 16) else {
            break;
        };
        if size == 0 {
            complete = true;
            break;
        }
        let have = usize::try_from(size).unwrap_or(usize::MAX).min(rest.len());
        body.extend_from_slice(&rest[..have]);
        rest = &rest[have..];
        if have as u64 != size {
            break;
        }
        let Some(after) = rest.strip_prefix(b"\r\n").or(rest.strip_prefix(b"\n")) else {
            break;
        };
        rest = after;
    }
    Expected { body, complete }
}

fn answer(response: &[u8], step: usize) {
    let mut wire = feed(response);
    let framing = match read_head(&mut wire) {
        Ok(framing) => framing,
        Err(error) => {
            assert_ne!(Refusal::from_io(&error), Refusal::Stalled);
            assert!(!Refusal::from_io(&error).describe().is_empty());
            return;
        }
    };
    let expected = strict(&response[..response.len().min(LONGEST_FEED)])
        .expect("a malformed head was accepted");
    let mut body = Body {
        wire,
        framing,
        watch: None,
        responded: Instant::now(),
    };
    let mut out = vec![0; step];
    let mut read = Vec::new();
    let complete = loop {
        match body.read(&mut out) {
            Ok(0) => break true,
            Ok(count) => read.extend_from_slice(&out[..count]),
            Err(_) => break false,
        }
    };
    assert_eq!(complete, expected.complete, "the end of the body");
    if complete {
        assert_eq!(read, expected.body);
        assert_eq!(body.read(&mut out).ok(), Some(0));
    } else {
        assert!(expected.body.starts_with(&read));
    }
}

pub fn response(data: &[u8]) {
    let step = 1 + data.iter().map(|b| usize::from(*b)).sum::<usize>() % 700;
    answer(data, step);
}

pub fn shaped(data: &[u8]) {
    let mut source = Source::new(data);
    let step = 1 + source.below(2000);
    let mut out = source.pick(&["HTTP/1.1 200 OK", "HTTP/1.0 200", "HTTP/1.1 +20 OK", "HTTP/1.1 404 No"])
        .as_bytes()
        .to_vec();
    out.extend(source.pick(&["\r\n", "\n"]).as_bytes());
    for _ in 0..source.below(5) {
        out.extend(
            source
                .pick(&[
                    "Content-Length",
                    "content-length",
                    "Transfer-Encoding",
                    "transfer-encoding",
                    "Content-Type",
                    "Content-Length ",
                    " Transfer-Encoding",
                    "",
                ])
                .as_bytes(),
        );
        out.extend(source.pick(&[":", ": ", ":\t", " : "]).as_bytes());
        out.extend(match source.byte() % 8 {
            0..=2 => source.number().to_string().into_bytes(),
            3..=5 => b"chunked".to_vec(),
            6 => format!("+{}", source.byte()).into_bytes(),
            _ => source.block().to_vec(),
        });
        out.extend(b"\r\n");
    }
    out.extend(b"\r\n");
    for _ in 0..source.below(12) {
        let content = source.block();
        let size = if source.byte() & 7 == 0 {
            source.number()
        } else {
            content.len() as u64
        };
        let prefix = source.pick(&["", "", "", "0", "+", " ", "0x"]);
        out.extend(format!("{prefix}{size:x}").into_bytes());
        out.extend(source.pick(&["\r\n", "\r\n", "\n", ";x=y\r\n", " \r\n"]).as_bytes());
        out.extend(content);
        out.extend(source.pick(&["\r\n", "\r\n", "\r\n", "\n", "x"]).as_bytes());
    }
    out.extend(source.rest());
    answer(&out, step);
}

fn decoded(path: &str) -> Vec<u8> {
    let bytes = path.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let pair = path.get(at + 1..at + 3).and_then(|pair| number(pair, 16));
        match pair {
            Some(byte) if bytes[at] == b'%' => {
                out.push(byte as u8);
                at += 3;
            }
            _ => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    out
}

pub(crate) fn within(prefix: &str, target: &str) {
    let path = target.split('?').next().unwrap_or_default();
    let path = decoded(path);
    let mut resolved: Vec<&[u8]> = Vec::new();
    for segment in path.split(|b| *b == b'/' || *b == b'\\') {
        match segment {
            b"" | b"." => {}
            b".." => {
                resolved.pop();
            }
            _ => resolved.push(segment),
        }
    }
    let prefix = decoded(prefix);
    let wanted: Vec<&[u8]> = prefix
        .split(|b| *b == b'/')
        .filter(|segment| !segment.is_empty())
        .collect();
    assert!(resolved.starts_with(&wanted), "the target leaves the prefix");
}

const WORDS: [&str; 30] = [
    "http://",
    "https://",
    "127.0.0.1",
    ":8080",
    ":80",
    "[::1]",
    "[::ffff:127.0.0.1]",
    "192.0.2.1",
    "localhost",
    "/",
    "/",
    "/a/",
    "a",
    ".wav",
    "..",
    ".",
    "/../",
    "%2e",
    "%2F",
    "%5c",
    "%25",
    "2e",
    "\\",
    "?",
    "#",
    "@",
    ":",
    " ",
    "\r\n",
    "\u{e9}",
];

pub fn url(data: &[u8]) {
    let mut source = Source::new(data);
    let origin = if source.bool() {
        source.text(&WORDS)
    } else {
        "http://127.0.0.1:8080/a/".to_string()
    };
    let Ok(parsed) = Origin::parse(&origin) else {
        return;
    };
    assert!(parsed.addr().ip().is_loopback());
    assert!(!parsed.secured());
    let url = if source.bool() {
        format!("{origin}{}", source.text(&WORDS))
    } else {
        source.text(&WORDS)
    };
    let Ok(target) = parsed.admit(&url) else {
        return;
    };
    assert!(url.len() <= MAX_URL_BYTES);
    assert_eq!(format!("http://{}{target}", parsed.host()), url);
    assert!(target.bytes().all(|b| b.is_ascii_graphic()));
    within(&parsed.prefix, target);
}
