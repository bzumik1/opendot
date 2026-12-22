use crate::output::Order;
#[cfg(feature = "announce-https")]
use crate::{
    https_source::{Fault, Identity, Pin, Site, Stream, Trust},
    session_time::Missing,
};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_URL_BYTES: usize = 2048;
const MAX_HEAD_BYTES: usize = 8 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 256;
const READ_SLICE: Duration = Duration::from_millis(50);

const PLAIN: &str = "http://";

#[derive(Debug, Clone)]
pub struct Origin {
    scheme: &'static str,
    addr: SocketAddr,
    host: String,
    prefix: String,
    #[cfg(feature = "announce-https")]
    identity: Option<Identity>,
}

impl Origin {
    pub fn parse(text: &str) -> Result<Self, String> {
        let (host, path, addr) = split_url(text, PLAIN)
            .and_then(|(host, path)| Some((host, path, literal(host)?)))
            .ok_or("the announcement source must be http://LOOPBACK-IP:PORT/PATH/")?;
        if !addr.ip().is_loopback() {
            return Err("the announcement source must be a loopback address".into());
        }
        if !path.ends_with('/') || path.contains(['?', '#']) || !clean_path(path) {
            return Err("the announcement source path must be plain and end with /".into());
        }
        Ok(Self {
            scheme: PLAIN,
            addr,
            host: host.to_string(),
            prefix: path.to_string(),
            #[cfg(feature = "announce-https")]
            identity: None,
        })
    }

    #[cfg(feature = "announce-https")]
    pub fn secure(site: &Site, pins: &[Pin], trust: &Arc<Trust>) -> Result<Self, String> {
        let (addr, identity) = site.locate(pins, trust)?;
        Ok(Self {
            scheme: "https://",
            addr,
            host: site.authority().to_string(),
            prefix: site.prefix().to_string(),
            identity: Some(identity),
        })
    }

    pub fn admit<'a>(&self, url: &'a str) -> Result<&'a str, Refusal> {
        if url.len() > MAX_URL_BYTES || url.bytes().any(|b| !(0x21..0x7f).contains(&b)) {
            return Err(Refusal::NotApproved);
        }
        let (host, target) = split_url(url, self.scheme).ok_or(Refusal::NotApproved)?;
        let path = target.split(['?', '#']).next().unwrap_or_default();
        if host != self.host
            || target.contains('#')
            || !path.starts_with(&self.prefix)
            || !clean_path(path)
        {
            return Err(Refusal::NotApproved);
        }
        Ok(target)
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn secured(&self) -> bool {
        self.scheme != PLAIN
    }

    pub fn host(&self) -> &str {
        &self.host
    }
}

pub fn split_url<'a>(text: &'a str, scheme: &str) -> Option<(&'a str, &'a str)> {
    let rest = text.strip_prefix(scheme)?;
    let (host, path) = rest.split_at(rest.find('/')?);
    (!host.contains('@')).then_some((host, path))
}

fn literal(host: &str) -> Option<SocketAddr> {
    let (ip, port) = if let Some(inner) = host.strip_prefix('[') {
        let (ip, port) = inner.split_once("]:")?;
        (ip, port)
    } else {
        host.rsplit_once(':')?
    };
    let ip: IpAddr = ip.parse().ok()?;
    if port.is_empty() || port.starts_with('0') || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    Some(SocketAddr::new(ip, port))
}

pub fn clean_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    path.starts_with('/')
        && !path.contains('\\')
        && !lower.contains("%2e")
        && !lower.contains("%2f")
        && !lower.contains("%5c")
        && !path.contains("//")
        && path
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .split('/')
            .all(|segment| segment != "." && segment != "..")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NotApproved,
    Connect,
    ResponseTimeout,
    Stalled,
    BadResponse,
    Redirect,
    Status(u16),
    Cancelled,
    Io,
    #[cfg(feature = "announce-https")]
    Tls(Fault),
}

impl Refusal {
    pub fn describe(self) -> String {
        match self {
            Self::NotApproved => "source not approved".into(),
            Self::Connect => "cannot connect".into(),
            Self::ResponseTimeout => "no response in time".into(),
            Self::Stalled => "stream stalled".into(),
            Self::BadResponse => "malformed HTTP response".into(),
            Self::Redirect => "redirect refused".into(),
            Self::Status(code) => format!("HTTP status {code}"),
            Self::Cancelled => "cancelled".into(),
            Self::Io => "connection failed".into(),
            #[cfg(feature = "announce-https")]
            Self::Tls(fault) => fault.describe().into(),
        }
    }

    pub fn from_io(error: &io::Error) -> Self {
        error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<RefusalError>())
            .map_or(Self::Io, |e| e.0)
    }
}

#[derive(Debug)]
struct RefusalError(Refusal);

impl std::fmt::Display for RefusalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.describe())
    }
}

impl std::error::Error for RefusalError {}

fn refusal(kind: Refusal) -> io::Error {
    io::Error::other(RefusalError(kind))
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub connect: Duration,
    #[cfg(feature = "announce-https")]
    pub handshake: Duration,
    pub response: Duration,
    pub stall: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(3),
            #[cfg(feature = "announce-https")]
            handshake: Duration::from_secs(5),
            response: Duration::from_secs(10),
            stall: Duration::from_secs(5),
        }
    }
}

enum Transport {
    Plain(TcpStream),
    #[cfg(feature = "announce-https")]
    Tls(Box<Stream>),
}

impl Transport {
    fn open(
        origin: &Origin,
        limits: Limits,
        cancel: &AtomicBool,
        order: &Order,
    ) -> Result<Self, Refusal> {
        #[cfg(feature = "announce-https")]
        if let Some(identity) = &origin.identity {
            let clock = order.clock.as_ref().ok_or(Fault::NoTime)?;
            let sample = clock.sample(cancel).map_err(|missing| match missing {
                Missing::Cancelled => Refusal::Cancelled,
                Missing::Unanswered => Fault::NoTime.into(),
                Missing::Invalid => Fault::BadTime.into(),
            })?;
            let stream = Stream::open(origin.addr(), identity, sample, limits, cancel)?;
            return Ok(Self::Tls(Box::new(stream)));
        }
        let _ = order;
        let stream = connect(origin.addr(), limits.connect, cancel)?;
        stream
            .set_nodelay(true)
            .and_then(|()| stream.set_read_timeout(Some(READ_SLICE)))
            .and_then(|()| stream.set_write_timeout(Some(limits.connect)))
            .map_err(|_| Refusal::Io)?;
        Ok(Self::Plain(stream))
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::Plain(stream) => stream.write_all(bytes),
            #[cfg(feature = "announce-https")]
            Self::Tls(stream) => stream.write_all(bytes),
        }
    }

    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(out),
            #[cfg(feature = "announce-https")]
            Self::Tls(stream) => stream.read(out),
        }
    }
}

struct Wire {
    stream: Transport,
    cancel: Arc<AtomicBool>,
    stall: Duration,
    deadline: Option<Instant>,
    deadline_kind: Refusal,
    buffer: Box<[u8; 1024]>,
    start: usize,
    end: usize,
}

impl Wire {
    fn fill(&mut self) -> io::Result<usize> {
        let began = Instant::now();
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(refusal(Refusal::Cancelled));
            }
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(refusal(self.deadline_kind));
            }
            if began.elapsed() >= self.stall {
                return Err(refusal(Refusal::Stalled));
            }
            match self.stream.read(&mut self.buffer[..]) {
                Ok(read) => {
                    self.start = 0;
                    self.end = read;
                    return Ok(read);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(_) => return Err(refusal(Refusal::Io)),
            }
        }
    }

    fn byte(&mut self) -> io::Result<Option<u8>> {
        if self.start == self.end && self.fill()? == 0 {
            return Ok(None);
        }
        self.start += 1;
        Ok(Some(self.buffer[self.start - 1]))
    }

    fn line(&mut self, limit: usize, budget: &mut usize) -> io::Result<String> {
        let mut line = Vec::new();
        loop {
            let byte = self.byte()?.ok_or_else(|| refusal(Refusal::BadResponse))?;
            *budget = budget
                .checked_sub(1)
                .ok_or_else(|| refusal(Refusal::BadResponse))?;
            if byte == b'\n' {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return String::from_utf8(line).map_err(|_| refusal(Refusal::BadResponse));
            }
            if line.len() >= limit {
                return Err(refusal(Refusal::BadResponse));
            }
            line.push(byte);
        }
    }
}

impl Read for Wire {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.start == self.end && self.fill()? == 0 {
            return Ok(0);
        }
        let count = out.len().min(self.end - self.start);
        out[..count].copy_from_slice(&self.buffer[self.start..self.start + count]);
        self.start += count;
        Ok(count)
    }
}

enum Framing {
    Length(u64),
    Chunked { left: u64, done: bool },
    Close,
}

pub struct Body {
    wire: Wire,
    framing: Framing,
    pub responded: Instant,
}

impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match &mut self.framing {
            Framing::Close => self.wire.read(out),
            Framing::Length(left) => {
                if *left == 0 {
                    return Ok(0);
                }
                let want = out.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let read = self.wire.read(&mut out[..want])?;
                if read == 0 {
                    return Err(io::Error::new(ErrorKind::UnexpectedEof, "short body"));
                }
                *left -= read as u64;
                Ok(read)
            }
            Framing::Chunked { left, done } => {
                if *done {
                    return Ok(0);
                }
                if *left == 0 {
                    let mut budget = MAX_CHUNK_LINE_BYTES * 2;
                    let line = self.wire.line(MAX_CHUNK_LINE_BYTES, &mut budget)?;
                    let size = line.split(';').next().unwrap_or_default().trim();
                    let size = number(size, 16).ok_or_else(|| refusal(Refusal::BadResponse))?;
                    if size == 0 {
                        *done = true;
                        return Ok(0);
                    }
                    *left = size;
                }
                let want = out.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let read = self.wire.read(&mut out[..want])?;
                if read == 0 {
                    return Err(io::Error::new(ErrorKind::UnexpectedEof, "short chunk"));
                }
                *left -= read as u64;
                if *left == 0 {
                    let mut budget = 2;
                    if !self.wire.line(1, &mut budget)?.is_empty() {
                        return Err(refusal(Refusal::BadResponse));
                    }
                }
                Ok(read)
            }
        }
    }
}

pub fn fetch(
    origin: &Origin,
    target: &str,
    limits: Limits,
    cancel: Arc<AtomicBool>,
    order: &Order,
) -> Result<Body, Refusal> {
    let mut started = Instant::now();
    let mut stream = Transport::open(origin, limits, &cancel, order)?;
    if origin.secured() {
        started = Instant::now();
    }
    let request = format!(
        "GET {target} HTTP/1.1\r\nHost: {}\r\nUser-Agent: opendot-agent/{}\r\nAccept: audio/wav, audio/x-wav\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        origin.host(),
        env!("CARGO_PKG_VERSION")
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|_| Refusal::Io)?;
    let mut wire = Wire {
        stream,
        cancel,
        stall: limits.response,
        deadline: Some(started + limits.response),
        deadline_kind: Refusal::ResponseTimeout,
        buffer: Box::new([0; 1024]),
        start: 0,
        end: 0,
    };
    let framing = read_head(&mut wire).map_err(|e| Refusal::from_io(&e))?;
    wire.deadline = None;
    wire.stall = limits.stall;
    Ok(Body {
        wire,
        framing,
        responded: Instant::now(),
    })
}

fn number(text: &str, radix: u32) -> Option<u64> {
    let digits = text.chars().all(|c| c.is_digit(radix));
    digits.then(|| u64::from_str_radix(text, radix).ok())?
}

fn header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn read_head(wire: &mut Wire) -> io::Result<Framing> {
    let mut budget = MAX_HEAD_BYTES;
    let status = wire.line(MAX_HEAD_BYTES, &mut budget)?;
    let mut parts = status.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    let code: u16 = parts
        .next()
        .filter(|c| c.len() == 3)
        .and_then(|c| number(c, 10))
        .and_then(|c| c.try_into().ok())
        .ok_or_else(|| refusal(Refusal::BadResponse))?;
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(refusal(Refusal::BadResponse));
    }
    let mut length = None;
    let mut chunked = false;
    loop {
        let line = wire.line(MAX_HEAD_BYTES, &mut budget)?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .filter(|(name, _)| header_name(name))
            .ok_or_else(|| refusal(Refusal::BadResponse))?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            let parsed = number(value, 10).ok_or_else(|| refusal(Refusal::BadResponse))?;
            if length.is_some_and(|l| l != parsed) {
                return Err(refusal(Refusal::BadResponse));
            }
            length = Some(parsed);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if !value.eq_ignore_ascii_case("chunked") {
                return Err(refusal(Refusal::BadResponse));
            }
            chunked = true;
        }
    }
    match code {
        200 => {}
        300..=399 => return Err(refusal(Refusal::Redirect)),
        _ => return Err(refusal(Refusal::Status(code))),
    }
    Ok(match (chunked, length) {
        (true, Some(_)) => return Err(refusal(Refusal::BadResponse)),
        (true, None) => Framing::Chunked {
            left: 0,
            done: false,
        },
        (false, Some(length)) => Framing::Length(length),
        (false, None) => Framing::Close,
    })
}

fn begin_connect(addr: SocketAddr) -> io::Result<TcpStream> {
    let family = if addr.is_ipv4() {
        libc::AF_INET
    } else {
        libc::AF_INET6
    };
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let kind = libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let kind = libc::SOCK_STREAM;
    let socket = unsafe { libc::socket(family, kind, 0) };
    if socket < 0 {
        return Err(io::Error::last_os_error());
    }
    let socket = unsafe { OwnedFd::from_raw_fd(socket) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    if unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let socket = {
        let stream = TcpStream::from(socket);
        stream.set_nonblocking(true)?;
        OwnedFd::from(stream)
    };
    let result = match addr {
        SocketAddr::V4(v4) => {
            let mut raw: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            raw.sin_family = libc::AF_INET as libc::sa_family_t;
            raw.sin_port = v4.port().to_be();
            raw.sin_addr.s_addr = u32::from_ne_bytes(v4.ip().octets());
            let size = size_of_val(&raw) as libc::socklen_t;
            unsafe { libc::connect(socket.as_raw_fd(), (&raw const raw).cast(), size) }
        }
        SocketAddr::V6(v6) => {
            let mut raw: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
            raw.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            raw.sin6_port = v6.port().to_be();
            raw.sin6_addr.s6_addr = v6.ip().octets();
            let size = size_of_val(&raw) as libc::socklen_t;
            unsafe { libc::connect(socket.as_raw_fd(), (&raw const raw).cast(), size) }
        }
    };
    if result != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EINPROGRESS) {
            return Err(error);
        }
    }
    Ok(TcpStream::from(socket))
}

pub(crate) fn connect(
    addr: SocketAddr,
    limit: Duration,
    cancel: &AtomicBool,
) -> Result<TcpStream, Refusal> {
    if cancel.load(Ordering::SeqCst) {
        return Err(Refusal::Cancelled);
    }
    let deadline = Instant::now() + limit;
    let stream = begin_connect(addr).map_err(|_| Refusal::Connect)?;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(Refusal::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(Refusal::Connect);
        }
        let mut fd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        let slice = READ_SLICE.as_millis() as libc::c_int;
        let ready = unsafe { libc::poll(&raw mut fd, 1, slice) };
        if ready > 0 {
            break;
        }
        if ready < 0 && io::Error::last_os_error().kind() != ErrorKind::Interrupted {
            return Err(Refusal::Connect);
        }
    }
    if !matches!(stream.take_error(), Ok(None)) {
        return Err(Refusal::Connect);
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(Refusal::Cancelled);
    }
    stream
        .set_nonblocking(false)
        .map_err(|_| Refusal::Connect)?;
    Ok(stream)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{
        net::TcpListener,
        sync::mpsc,
        thread::{self, JoinHandle},
    };

    pub struct Script {
        pub addr: SocketAddr,
        pub handle: JoinHandle<Option<String>>,
    }

    pub fn serve(respond: impl FnOnce(TcpStream) + Send + 'static) -> Script {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let started = Instant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if started.elapsed() < Duration::from_secs(3) => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => return None,
                }
            };
            stream.set_nonblocking(false).unwrap();
            let head = read_request(&mut stream);
            respond(stream);
            Some(head)
        });
        Script { addr, handle }
    }

    pub fn read_request(stream: &mut TcpStream) -> String {
        let mut head = Vec::new();
        let mut byte = [0u8];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).unwrap_or(0) == 0 {
                break;
            }
            head.push(byte[0]);
        }
        String::from_utf8(head).unwrap()
    }

    pub fn origin(addr: SocketAddr) -> Origin {
        Origin::parse(&format!("http://{addr}/announce/")).unwrap()
    }

    pub fn quick() -> Limits {
        Limits {
            connect: Duration::from_secs(1),
            #[cfg(feature = "announce-https")]
            handshake: Duration::from_millis(400),
            response: Duration::from_millis(400),
            stall: Duration::from_millis(300),
        }
    }

    fn body(addr: SocketAddr, limits: Limits) -> Result<Vec<u8>, Refusal> {
        let mut body = fetch(
            &origin(addr),
            "/announce/a.wav",
            limits,
            Arc::new(AtomicBool::new(false)),
            &Order::now(),
        )?;
        let mut out = Vec::new();
        body.read_to_end(&mut out)
            .map_err(|e| Refusal::from_io(&e))?;
        Ok(out)
    }

    #[test]
    fn origin_policy() {
        for good in [
            "http://127.0.0.1:8080/announce/",
            "http://[::1]:80/a/",
            "http://127.0.0.2:1/x/y/",
        ] {
            assert!(Origin::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "https://127.0.0.1:8080/a/",
            "http://localhost:8080/a/",
            "http://192.0.2.1:8080/a/",
            "http://127.0.0.1/a/",
            "http://127.0.0.1:080/a/",
            "http://127.0.0.1:8080/a",
            "http://127.0.0.1:8080/a/?x=1/",
            "http://user@127.0.0.1:8080/a/",
            "http://127.0.0.1:8080/a/../",
            "http://127.0.0.1:8080//",
        ] {
            assert!(Origin::parse(bad).is_err(), "{bad}");
        }
        let origin = Origin::parse("http://127.0.0.1:8080/announce/").unwrap();
        assert_eq!(
            origin.admit("http://127.0.0.1:8080/announce/x.wav?token=abc"),
            Ok("/announce/x.wav?token=abc")
        );
        for bad in [
            "http://127.0.0.1:8081/announce/x.wav",
            "http://127.0.0.2:8080/announce/x.wav",
            "http://[::ffff:127.0.0.1]:8080/announce/x.wav",
            "http://127.0.0.1:8080/other/x.wav",
            "http://127.0.0.1:8080/announce/../x.wav",
            "http://127.0.0.1:8080/announce/%2e%2e/x.wav",
            "http://127.0.0.1:8080/announce/%2fx.wav",
            "http://127.0.0.1:8080/announce/a\\b.wav",
            "http://127.0.0.1:8080/announce/x.wav#f",
            "http://127.0.0.1:8080/announce/x y.wav",
            "http://u:p@127.0.0.1:8080/announce/x.wav",
            "https://127.0.0.1:8080/announce/x.wav",
            "http://127.0.0.1:8080/announcex.wav",
            "http://127.0.0.1:8080/announce/\nx",
        ] {
            assert_eq!(origin.admit(bad), Err(Refusal::NotApproved), "{bad}");
        }
        assert_eq!(
            origin.admit(&format!(
                "http://127.0.0.1:8080/announce/{}",
                "a".repeat(2100)
            )),
            Err(Refusal::NotApproved)
        );
    }

    #[test]
    fn request_and_body_framings() {
        let script = serve(|mut s| {
            for piece in [
                &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n"[..],
                b"\r\n3;x=y\r\nabc\r",
                b"\n1",
                b"0\r\n0123456789abcdef\r\n0\r\n\r\n",
            ] {
                s.write_all(piece).unwrap();
                thread::sleep(Duration::from_millis(5));
            }
        });
        assert_eq!(body(script.addr, quick()).unwrap(), b"abc0123456789abcdef");
        let request = script.handle.join().unwrap().unwrap();
        assert!(request.starts_with("GET /announce/a.wav HTTP/1.1\r\nHost: 127.0.0.1:"));
        assert!(request.contains("Connection: close\r\n"));

        let script = serve(|mut s| {
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nwxyzEXTRA")
                .unwrap();
        });
        assert_eq!(body(script.addr, quick()).unwrap(), b"wxyz");

        let script = serve(|mut s| {
            s.write_all(b"HTTP/1.0 200 OK\r\n\r\nuntil close").unwrap();
        });
        assert_eq!(body(script.addr, quick()).unwrap(), b"until close");

        let script = serve(|mut s| {
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort")
                .unwrap();
        });
        assert_eq!(body(script.addr, quick()), Err(Refusal::Io));
    }

    #[test]
    fn refuses_redirects_errors_and_malformed_heads() {
        let cases: [(&[u8], Refusal); 8] = [
            (
                b"HTTP/1.1 302 Found\r\nLocation: http://192.0.2.1/x\r\n\r\n",
                Refusal::Redirect,
            ),
            (b"HTTP/1.1 404 Not Found\r\n\r\n", Refusal::Status(404)),
            (
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
                Refusal::BadResponse,
            ),
            (
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n",
                Refusal::BadResponse,
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\n",
                Refusal::BadResponse,
            ),
            (b"ICY 200 OK\r\n\r\n", Refusal::BadResponse),
            (b"HTTP/1.1 200 OK\r\nno colon\r\n\r\n", Refusal::BadResponse),
            (
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
                Refusal::BadResponse,
            ),
        ];
        let malformed: [&[u8]; 6] = [
            b"HTTP/1.1 +20 OK\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: +3\r\n\r\nabc",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n+3\r\nabc\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding : chunked\r\n\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nX: a\r\n Content-Length: 3\r\n\r\nabc",
            b"HTTP/1.1 200 OK\r\n: empty\r\n\r\n",
        ];
        let malformed = malformed.map(|response| (response, Refusal::BadResponse));
        for (response, expected) in cases.into_iter().chain(malformed) {
            let script = serve(move |mut s| s.write_all(response).unwrap());
            assert_eq!(body(script.addr, quick()), Err(expected));
        }
        let script = serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n");
            let _ = s.write_all(&vec![b'a'; MAX_HEAD_BYTES]);
        });
        assert_eq!(body(script.addr, quick()), Err(Refusal::BadResponse));
    }

    #[test]
    fn time_limits() {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |_s| {
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let started = Instant::now();
        assert_eq!(body(script.addr, quick()), Err(Refusal::ResponseTimeout));
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(400) && elapsed < Duration::from_millis(700),
            "{elapsed:?}"
        );
        drop(hold);

        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            for _ in 0..20 {
                let _ = s.write_all(b"HTTP/1.1 ");
                thread::sleep(Duration::from_millis(30));
            }
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let started = Instant::now();
        assert_eq!(body(script.addr, quick()), Err(Refusal::ResponseTimeout));
        assert!(started.elapsed() < Duration::from_millis(700));
        drop(hold);

        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            s.write_all(b"HTTP/1.1 200 OK\r\n\r\nsome").unwrap();
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let started = Instant::now();
        assert_eq!(body(script.addr, quick()), Err(Refusal::Stalled));
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(300) && elapsed < Duration::from_millis(600),
            "{elapsed:?}"
        );
        drop(hold);

        let unused = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = unused.local_addr().unwrap();
        drop(unused);
        assert_eq!(body(addr, quick()), Err(Refusal::Connect));
    }

    #[test]
    fn cancel_ends_a_stalled_read() {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            s.write_all(b"HTTP/1.1 200 OK\r\n\r\nsome").unwrap();
            let _ = release.recv_timeout(Duration::from_secs(5));
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let limits = Limits {
            stall: Duration::from_secs(5),
            ..quick()
        };
        let mut body = fetch(
            &origin(script.addr),
            "/announce/a.wav",
            limits,
            Arc::clone(&cancel),
            &Order::now(),
        )
        .unwrap();
        let mut four = [0u8; 4];
        body.read_exact(&mut four).unwrap();
        let flag = Arc::clone(&cancel);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        let error = body.read(&mut four).unwrap_err();
        assert_eq!(Refusal::from_io(&error), Refusal::Cancelled);
        assert!(started.elapsed() < Duration::from_millis(300));
        drop(hold);
    }

    #[cfg(target_os = "linux")]
    fn full() -> (TcpListener, Vec<TcpStream>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let addr = listener.local_addr().unwrap();
        let wait = Duration::from_millis(100);
        let held: Vec<TcpStream> = (0..4)
            .map_while(|_| TcpStream::connect_timeout(&addr, wait).ok())
            .collect();
        assert!(
            TcpStream::connect_timeout(&addr, wait).is_err(),
            "the backlog did not fill"
        );
        (listener, held)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cancel_ends_a_pending_connect() {
        let (listener, held) = full();
        let addr = listener.local_addr().unwrap();
        let patient = Limits {
            connect: Duration::from_secs(10),
            ..quick()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let fetching = thread::spawn(move || {
            fetch(
                &origin(addr),
                "/announce/a.wav",
                patient,
                stop,
                &Order::now(),
            )
            .map(|_| ())
        });
        thread::sleep(Duration::from_millis(200));
        assert!(!fetching.is_finished());
        let started = Instant::now();
        cancel.store(true, Ordering::SeqCst);
        assert_eq!(fetching.join().unwrap(), Err(Refusal::Cancelled));
        assert!(started.elapsed() < Duration::from_millis(500));
        drop((listener, held));
    }

    #[test]
    fn a_cancelled_fetch_never_connects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let result = fetch(
            &origin(listener.local_addr().unwrap()),
            "/announce/a.wav",
            quick(),
            Arc::new(AtomicBool::new(true)),
            &Order::now(),
        )
        .map(|_| ());
        assert_eq!(result, Err(Refusal::Cancelled));
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}
