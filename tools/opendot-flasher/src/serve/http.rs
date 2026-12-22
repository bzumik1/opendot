use super::security::Rules;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

pub struct Request {
    pub method: String,
    pub target: String,
    pub minor: u8,
    pub headers: Vec<(String, String)>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(key, _)| key == name).count()
    }

    pub fn content_length(&self) -> Result<Option<u64>, &'static str> {
        if self.header("transfer-encoding").is_some() {
            return Err("Chunked bodies are not accepted.");
        }
        match self.count("content-length") {
            0 => Ok(None),
            1 => {
                let text = self.header("content-length").unwrap_or("");
                if text.is_empty()
                    || text.len() > 18
                    || !text.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return Err("The Content-Length is not valid.");
                }
                Ok(text.parse().ok())
            }
            _ => Err("There is more than one Content-Length header."),
        }
    }

    pub fn has_token(&self, name: &str, token: &str) -> bool {
        self.header(name).is_some_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    }
}

#[derive(Debug)]
pub enum ReadError {
    Closed,
    Timeout,
    TooLarge,
    Bad,
    Io(io::Error),
}

pub fn read_request(
    stream: &mut TcpStream,
    limit: usize,
    time: Duration,
) -> Result<(Request, Vec<u8>), ReadError> {
    let deadline = Instant::now() + time;
    let mut buffer: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ReadError::Timeout);
        }
        stream.set_read_timeout(Some(left)).map_err(ReadError::Io)?;
        let count = match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(if buffer.is_empty() {
                    ReadError::Closed
                } else {
                    ReadError::Bad
                });
            }
            Ok(count) => count,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(ReadError::Timeout);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(ReadError::Io(error)),
        };
        buffer.extend_from_slice(&chunk[..count]);
        let mut slots = [httparse::EMPTY_HEADER; 64];
        let mut parsed = httparse::Request::new(&mut slots);
        match parsed.parse(&buffer) {
            Ok(httparse::Status::Complete(used)) => {
                let mut headers = Vec::new();
                for header in parsed.headers.iter() {
                    let value = std::str::from_utf8(header.value).map_err(|_| ReadError::Bad)?;
                    headers.push((header.name.to_ascii_lowercase(), value.trim().to_owned()));
                }
                let request = Request {
                    method: parsed.method.unwrap_or("").to_owned(),
                    target: parsed.path.unwrap_or("").to_owned(),
                    minor: parsed.version.unwrap_or(0),
                    headers,
                };
                return Ok((request, buffer[used..].to_vec()));
            }
            Ok(httparse::Status::Partial) => {
                if buffer.len() >= limit {
                    return Err(ReadError::TooLarge);
                }
            }
            Err(httparse::Error::TooManyHeaders) => return Err(ReadError::TooLarge),
            Err(_) => return Err(ReadError::Bad),
        }
        if buffer.len() > limit {
            return Err(ReadError::TooLarge);
        }
    }
}

pub fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        417 => "Expectation Failed",
        421 => "Misdirected Request",
        426 => "Upgrade Required",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

pub struct Reply<'a> {
    pub status: u16,
    pub content_type: &'a str,
    pub body: &'a [u8],
    pub extra: Vec<(&'static str, String)>,
}

impl<'a> Reply<'a> {
    pub fn json(status: u16, body: &'a [u8]) -> Self {
        Self {
            status,
            content_type: "application/json",
            body,
            extra: Vec::new(),
        }
    }

    pub fn empty(status: u16) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            body: b"",
            extra: Vec::new(),
        }
    }
}

pub fn write_reply(stream: &mut TcpStream, rules: &Rules, reply: &Reply<'_>) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", reply.status, reason(reply.status));
    for (name, value) in rules.headers() {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    for (name, value) in &reply.extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if reply.status != 101 && reply.status != 204 {
        head.push_str(&format!("Content-Type: {}\r\n", reply.content_type));
        head.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
    }
    if reply.status != 101 {
        head.push_str("Connection: close\r\n");
    }
    head.push_str("\r\n");
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(head.as_bytes())?;
    if reply.status != 101 && reply.status != 204 {
        stream.write_all(reply.body)?;
    }
    stream.flush()
}

pub fn error_body(code: &str, text: &str) -> Vec<u8> {
    serde_json::json!({ "error": { "code": code, "text": text } })
        .to_string()
        .into_bytes()
}

pub fn finish(stream: &mut TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let mut sink = [0u8; 8192];
    let mut taken = 0usize;
    while taken < (1 << 20) {
        match stream.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(count) => taken += count,
        }
    }
}
