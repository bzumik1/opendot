use crate::output::Order;
#[cfg(feature = "announce-https")]
use crate::{
    https_source::{Fault, Identity, Pin, Site, Stream, Trust},
    session_time::{Clock, Missing, Sample},
};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_URL_BYTES: usize = 2048;
const MAX_HEAD_BYTES: usize = 8 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 256;
const READ_SLICE: Duration = Duration::from_millis(50);
const SILENT_SLICE: Duration = Duration::from_millis(10);

pub const SPEECH_RECEIVE_BYTES: usize = 64 * 1024;
const MEDIA_RECEIVE_BYTES: usize = 192 * 1024;
#[cfg(any(target_os = "linux", target_os = "android"))]
const KERNEL_SHARE: usize = 2;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const KERNEL_SHARE: usize = 1;

const PLAIN: &str = "http://";

#[derive(Debug, Clone)]
pub struct Origin {
    scheme: &'static str,
    addr: SocketAddr,
    host: String,
    prefix: String,
    foreign: bool,
    #[cfg(feature = "announce-https")]
    identity: Option<Identity>,
}

const MAX_MEDIA_ORIGINS: usize = 4;

#[derive(Debug, Clone)]
pub struct MediaOrigin(Origin);

impl MediaOrigin {
    pub fn parse(text: &str) -> Result<Self, String> {
        let (host, path, addr) = split_url(text, PLAIN)
            .and_then(|(host, path)| Some((host, path, literal(host)?)))
            .ok_or("the media source must be http://PRIVATE-IP:PORT/PATH/")?;
        let private = match addr.ip() {
            IpAddr::V4(ip) => ip.is_private(),
            IpAddr::V6(ip) => ip.is_unique_local(),
        };
        if !private {
            return Err("the media source must be an RFC 1918 or fc00::/7 address".into());
        }
        if path == "/" || !path.ends_with('/') || path.contains(['?', '#']) || !clean_path(path) {
            return Err(
                "the media source path must be plain, end with / and name a directory".into(),
            );
        }
        Ok(Self(Origin {
            scheme: PLAIN,
            addr,
            host: host.to_string(),
            prefix: path.to_string(),
            foreign: true,
            #[cfg(feature = "announce-https")]
            identity: None,
        }))
    }

    pub fn add(origins: &mut Vec<Self>, text: &str) -> Result<(), String> {
        let origin = Self::parse(text)?;
        if origins.len() == MAX_MEDIA_ORIGINS {
            return Err(format!(
                "--media-source can be given at most {MAX_MEDIA_ORIGINS} times"
            ));
        }
        if origins.iter().any(|known| known.0.addr != origin.0.addr) {
            return Err("every --media-source must name the same address and port".into());
        }
        if origins
            .iter()
            .any(|known| known.0.prefix == origin.0.prefix)
        {
            return Err("every --media-source must name another path".into());
        }
        origins.push(origin);
        Ok(())
    }

    pub fn origin(&self) -> &Origin {
        &self.0
    }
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
            foreign: false,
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
            foreign: false,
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
        host.split_once(':')?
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
    pub receive: usize,
}

impl Limits {
    pub fn media() -> Self {
        Self {
            response: Duration::from_secs(25),
            stall: Duration::from_secs(15),
            receive: MEDIA_RECEIVE_BYTES,
            ..Self::default()
        }
    }

    pub fn speech() -> Self {
        Self {
            response: Duration::from_secs(30),
            ..Self::default()
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(3),
            #[cfg(feature = "announce-https")]
            handshake: Duration::from_secs(5),
            response: Duration::from_secs(10),
            stall: Duration::from_secs(5),
            receive: SPEECH_RECEIVE_BYTES,
        }
    }
}

pub(crate) fn persist(
    limit: Duration,
    cancel: &AtomicBool,
    mut step: impl FnMut() -> io::Result<bool>,
) -> io::Result<()> {
    let deadline = Instant::now() + limit;
    loop {
        if cancel.load(Ordering::SeqCst) || Instant::now() >= deadline {
            return Err(ErrorKind::TimedOut.into());
        }
        match step() {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(feature = "announce-https")]
pub type Time = Option<Sample>;
#[cfg(not(feature = "announce-https"))]
#[derive(Clone, Copy)]
pub struct Time;

#[cfg(feature = "announce-https")]
pub fn time(origin: &Origin, cancel: &AtomicBool, order: &Order) -> Result<Time, Refusal> {
    ask(origin, order, |clock| clock.sample(cancel))
}

#[cfg(feature = "announce-https")]
pub fn last_time(origin: &Origin, cancel: &AtomicBool, order: &Order) -> Result<Time, Refusal> {
    ask(origin, order, |clock| clock.last_sample(cancel))
}

#[cfg(feature = "announce-https")]
fn ask(
    origin: &Origin,
    order: &Order,
    sample: impl FnOnce(&Clock) -> Result<Sample, Missing>,
) -> Result<Time, Refusal> {
    if !origin.secured() {
        return Ok(None);
    }
    let clock = order.clock.as_ref().ok_or(Fault::NoTime)?;
    sample(clock).map(Some).map_err(|missing| match missing {
        Missing::Cancelled => Refusal::Cancelled,
        Missing::Unanswered => Fault::NoTime.into(),
        Missing::Invalid => Fault::BadTime.into(),
    })
}

#[cfg(not(feature = "announce-https"))]
pub fn time(_: &Origin, _: &AtomicBool, _: &Order) -> Result<Time, Refusal> {
    Ok(Time)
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
        time: Time,
    ) -> Result<Self, Refusal> {
        #[cfg(feature = "announce-https")]
        if let Some(identity) = &origin.identity {
            let sample = time.ok_or(Fault::NoTime)?;
            let stream = Stream::open(origin.addr(), identity, sample, limits, cancel)?;
            return Ok(Self::Tls(Box::new(stream)));
        }
        let _ = time;
        let stream = connect(origin.addr(), limits, cancel)?;
        if origin.foreign && !peer_is_foreign(&stream) {
            return Err(Refusal::NotApproved);
        }
        stream
            .set_nodelay(true)
            .and_then(|()| stream.set_read_timeout(Some(READ_SLICE)))
            .and_then(|()| stream.set_write_timeout(Some(READ_SLICE)))
            .map_err(|_| Refusal::Io)?;
        Ok(Self::Plain(stream))
    }

    fn write_all(&mut self, bytes: &[u8], limit: Duration, cancel: &AtomicBool) -> io::Result<()> {
        match self {
            Self::Plain(stream) => {
                let mut rest = bytes;
                persist(limit, cancel, || {
                    let written = stream.write(rest)?;
                    if written == 0 {
                        return Err(ErrorKind::WriteZero.into());
                    }
                    rest = &rest[written..];
                    Ok(rest.is_empty())
                })
            }
            #[cfg(feature = "announce-https")]
            Self::Tls(stream) => stream.write_all(bytes, limit, cancel),
        }
    }

    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(out),
            #[cfg(feature = "announce-https")]
            Self::Tls(stream) => stream.read(out),
        }
    }

    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(stream) => stream,
            #[cfg(feature = "announce-https")]
            Self::Tls(stream) => stream.socket(),
        }
    }
}

fn peer_is_foreign(stream: &TcpStream) -> bool {
    match (stream.local_addr(), stream.peer_addr()) {
        (Ok(local), Ok(peer)) => local.ip() != peer.ip(),
        _ => false,
    }
}

struct Wire {
    stream: Transport,
    cancel: Arc<AtomicBool>,
    stall: Duration,
    deadline: Option<Instant>,
    deadline_kind: Refusal,
    waiting: Option<Instant>,
    tells: bool,
    buffer: Box<[u8; 1024]>,
    start: usize,
    end: usize,
}

impl Wire {
    fn fill(&mut self, tells: bool) -> io::Result<usize> {
        let began = *self.waiting.get_or_insert_with(Instant::now);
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
                    self.waiting = None;
                    self.start = 0;
                    self.end = read;
                    return Ok(read);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    if tells {
                        return Err(ErrorKind::WouldBlock.into());
                    }
                }
                Err(_) => return Err(refusal(Refusal::Io)),
            }
        }
    }

    fn ready(&mut self) -> io::Result<()> {
        if self.start == self.end {
            self.fill(self.tells)?;
        }
        Ok(())
    }

    fn byte(&mut self) -> io::Result<Option<u8>> {
        if self.start == self.end && self.fill(false)? == 0 {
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
        if self.start == self.end && self.fill(self.tells)? == 0 {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backlog {
    pub bytes: usize,
    pub closed: bool,
}

impl Body {
    pub fn within(&mut self, limit: Instant, late: Refusal) {
        self.wire.stall = Duration::MAX;
        self.wire.deadline = Some(limit);
        self.wire.deadline_kind = late;
    }

    pub fn stalls_after(&mut self, stall: Duration) {
        self.wire.stall = stall;
        self.wire.deadline = None;
    }

    pub fn tells_when_silent(&mut self) {
        let socket = self.wire.stream.socket();
        self.wire.tells = socket.set_read_timeout(Some(SILENT_SLICE)).is_ok();
    }

    pub fn capacity(&self) -> usize {
        receive_buffer(self.wire.stream.socket()).unwrap_or(0)
    }

    pub fn backlog(&self) -> Backlog {
        let fd = self.wire.stream.socket().as_raw_fd();
        let mut waiting: libc::c_int = 0;
        let asked = unsafe { libc::ioctl(fd, libc::FIONREAD, &raw mut waiting) };
        let bytes = if asked == 0 {
            usize::try_from(waiting).unwrap_or(0)
        } else {
            0
        };
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let ending = libc::POLLRDHUP;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let ending = libc::POLLHUP;
        let mut poll = libc::pollfd {
            fd,
            events: ending,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&raw mut poll, 1, 0) };
        let closed =
            asked != 0 || ready > 0 && poll.revents & (ending | libc::POLLHUP | libc::POLLERR) != 0;
        Backlog { bytes, closed }
    }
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
                    self.wire.ready()?;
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
    late: Option<Instant>,
    cancel: Arc<AtomicBool>,
    order: &Order,
) -> Result<Body, Refusal> {
    let time = time(origin, &cancel, order)?;
    fetch_at(origin, target, limits, late, cancel, time)
}

pub fn fetch_at(
    origin: &Origin,
    target: &str,
    limits: Limits,
    late: Option<Instant>,
    cancel: Arc<AtomicBool>,
    time: Time,
) -> Result<Body, Refusal> {
    let mut started = Instant::now();
    let mut stream = Transport::open(origin, limits, &cancel, time)?;
    if origin.secured() {
        started = Instant::now();
    }
    let request = format!(
        "GET {target} HTTP/1.1\r\nHost: {}\r\nUser-Agent: opendot-agent/{}\r\nAccept: audio/wav, audio/x-wav\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        origin.host(),
        env!("CARGO_PKG_VERSION")
    );
    stream
        .write_all(request.as_bytes(), limits.connect, &cancel)
        .map_err(|_| {
            if cancel.load(Ordering::SeqCst) {
                Refusal::Cancelled
            } else {
                Refusal::Io
            }
        })?;
    let mut wire = Wire {
        stream,
        cancel,
        stall: limits.response,
        deadline: Some(late.unwrap_or(started + limits.response)),
        deadline_kind: Refusal::ResponseTimeout,
        waiting: None,
        tells: false,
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

fn receive_buffer(socket: &impl AsRawFd) -> io::Result<usize> {
    let mut size: libc::c_int = 0;
    let mut length = size_of_val(&size) as libc::socklen_t;
    let read = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&raw mut size).cast(),
            &raw mut length,
        )
    };
    if read != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(usize::try_from(size).unwrap_or(0) / KERNEL_SHARE)
}

static CLAMP_TOLD: AtomicUsize = AtomicUsize::new(0);

fn bound_receive_buffer(socket: &impl AsRawFd, bytes: usize) -> io::Result<()> {
    let size = libc::c_int::try_from(bytes).map_err(|_| ErrorKind::InvalidInput)?;
    let set = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&raw const size).cast(),
            size_of_val(&size) as libc::socklen_t,
        )
    };
    if set != 0 {
        return Err(io::Error::last_os_error());
    }
    let held = receive_buffer(socket)?;
    if held < bytes && CLAMP_TOLD.fetch_max(bytes, Ordering::Relaxed) < bytes {
        eprintln!("stream: the kernel allows a receive buffer of {held} bytes, not {bytes}");
    }
    Ok(())
}

fn begin_connect(addr: SocketAddr, receive: usize) -> io::Result<TcpStream> {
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
    bound_receive_buffer(&socket, receive)?;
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
    limits: Limits,
    cancel: &AtomicBool,
) -> Result<TcpStream, Refusal> {
    if cancel.load(Ordering::SeqCst) {
        return Err(Refusal::Cancelled);
    }
    let deadline = Instant::now() + limits.connect;
    let stream = begin_connect(addr, limits.receive).map_err(|_| Refusal::Connect)?;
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
        serve_within(Duration::from_secs(3), respond)
    }

    pub fn serve_within(
        wait: Duration,
        respond: impl FnOnce(TcpStream) + Send + 'static,
    ) -> Script {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let started = Instant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if started.elapsed() < wait => {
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

    #[test]
    fn a_stalled_request_write_ends_at_its_cancel_or_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let origin = origin(listener.local_addr().unwrap());
        let time = time(&origin, &cancel, &Order::now()).unwrap();
        let mut stream = Transport::open(&origin, Limits::default(), &cancel, time).unwrap();
        let _held = listener.accept().unwrap();
        #[allow(irrefutable_let_patterns)]
        let Transport::Plain(socket) = &mut stream else {
            panic!("not plain");
        };
        socket.set_nonblocking(true).unwrap();
        for _ in 0..3 {
            while socket.write(&[0; 65_536]).is_ok() {}
            thread::sleep(Duration::from_millis(100));
        }
        socket.set_nonblocking(false).unwrap();
        let request = vec![0; 8 << 20];
        let began = Instant::now();
        let limit = Duration::from_millis(300);
        assert!(stream.write_all(&request, limit, &cancel).is_err());
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "{:?}",
            began.elapsed()
        );
        let stop = Arc::clone(&cancel);
        let stopper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            stop.store(true, Ordering::SeqCst);
        });
        let began = Instant::now();
        let limit = Duration::from_secs(10);
        assert!(stream.write_all(&request, limit, &cancel).is_err());
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "{:?}",
            began.elapsed()
        );
        stopper.join().unwrap();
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
            receive: SPEECH_RECEIVE_BYTES,
        }
    }

    fn body(addr: SocketAddr, limits: Limits) -> Result<Vec<u8>, Refusal> {
        let mut body = fetch(
            &origin(addr),
            "/announce/a.wav",
            limits,
            None,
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
            None,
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

    #[test]
    fn a_source_that_tells_when_it_is_silent_loses_no_byte_and_keeps_its_stall_limit() {
        let script = serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
            for part in ["3\r\nabc\r\n", "4", "\r\nde", "fg\r\n"] {
                let _ = s.write_all(part.as_bytes());
                thread::sleep(Duration::from_millis(100));
            }
            thread::sleep(Duration::from_secs(1));
        });
        let limits = Limits {
            stall: Duration::from_millis(400),
            ..quick()
        };
        let mut body = fetch(
            &origin(script.addr),
            "/announce/a.wav",
            limits,
            None,
            Arc::default(),
            &Order::now(),
        )
        .unwrap();
        body.tells_when_silent();
        let (mut heard, mut silent) = (Vec::new(), 0);
        let mut last = Instant::now();
        let error = loop {
            let mut out = [0; 8];
            match body.read(&mut out) {
                Ok(read) => {
                    heard.extend_from_slice(&out[..read]);
                    (silent, last) = (0, Instant::now());
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => silent += 1,
                Err(error) => break error,
            }
        };
        assert_eq!(heard, b"abcdefg");
        assert_eq!(Refusal::from_io(&error), Refusal::Stalled);
        assert!(silent >= 8, "told {silent} times");
        let waited = last.elapsed();
        assert!(waited >= Duration::from_millis(390) && waited < Duration::from_millis(600));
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
                None,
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

    fn media(text: &str) -> Result<MediaOrigin, String> {
        MediaOrigin::parse(text)
    }

    #[test]
    fn media_origin_policy() {
        for good in [
            "http://10.0.0.2:8095/media/",
            "http://10.255.255.255:1/a/",
            "http://172.16.0.2:80/a/b/",
            "http://172.31.255.254:80/a/",
            "http://192.168.0.2:8123/api/",
            "http://[fd00::2]:8095/media/",
            "http://[fc00::2]:1/x/",
            "http://[fdff::2]:65535/x/y/",
        ] {
            assert!(media(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "10.0.0.2:8095/media/",
            "https://10.0.0.2:8095/media/",
            "HTTP://10.0.0.2:8095/media/",
            "http://localhost:8095/media/",
            "http://example.com:80/media/",
            "http://nas.local:8095/media/",
            "http://127.0.0.1:8095/media/",
            "http://127.0.0.2:8095/media/",
            "http://[::1]:8095/media/",
            "http://169.254.169.254:80/media/",
            "http://169.254.0.1:80/media/",
            "http://[fe80::1]:80/media/",
            "http://100.64.0.1:80/media/",
            "http://100.127.255.254:80/media/",
            "http://fd00::2:80/media/",
            "http://fd00::2/media/",
            "http://[::ffff:10.0.0.2]:80/media/",
            "http://[::ffff:192.168.0.2]:80/media/",
            "http://[::ffff:127.0.0.1]:80/media/",
            "http://224.0.0.1:80/media/",
            "http://239.255.255.250:1900/media/",
            "http://[ff02::1]:80/media/",
            "http://0.0.0.0:80/media/",
            "http://[::]:80/media/",
            "http://255.255.255.255:80/media/",
            "http://8.8.8.8:80/media/",
            "http://11.0.0.2:80/media/",
            "http://172.15.255.254:80/media/",
            "http://172.32.0.2:80/media/",
            "http://192.167.0.2:80/media/",
            "http://192.169.0.2:80/media/",
            "http://[2001:db8::2]:80/media/",
            "http://[fe00::2]:80/media/",
            "http://[fb00::2]:80/media/",
            "http://10.0.0.2/media/",
            "http://10.0.0.2:/media/",
            "http://10.0.0.2:0/media/",
            "http://10.0.0.2:080/media/",
            "http://10.0.0.2:65536/media/",
            "http://10.0.0.2:8x/media/",
            "http://[fd00::2]/media/",
            "http://010.0.0.2:80/media/",
            "http://10.0.0.2:8095",
            "http://10.0.0.2:8095/",
            "http://10.0.0.2:8095//",
            "http://10.0.0.2:8095/media",
            "http://10.0.0.2:8095/media/?x=1/",
            "http://10.0.0.2:8095/media?x=1/",
            "http://10.0.0.2:8095/media/#x/",
            "http://10.0.0.2:8095/media/?/",
            "http://10.0.0.2:8095/media/../",
            "http://10.0.0.2:8095/media/./",
            "http://10.0.0.2:8095/../media/",
            "http://10.0.0.2:8095/media/%2e%2e/",
            "http://10.0.0.2:8095/media/%2E/",
            "http://10.0.0.2:8095/media/%2f/",
            "http://10.0.0.2:8095/media/%5C/",
            "http://10.0.0.2:8095/media\\x/",
            "http://10.0.0.2:8095/me//dia/",
            "http://user@10.0.0.2:8095/media/",
            "http://user:secret@10.0.0.2:8095/media/",
            "http://10.0.0.2:8095@10.0.0.3:80/media/",
        ] {
            assert!(media(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_media_origin_refuses_everything_outside_its_prefix() {
        for text in [
            "http://10.0.0.2:8095/media/",
            "http://[fd00::2]:8095/media/",
        ] {
            let origin = media(text).unwrap();
            let origin = origin.origin();
            let host = text.trim_end_matches("media/");
            assert_eq!(
                origin.admit(&format!("{host}media/a.wav?token=abc")),
                Ok("/media/a.wav?token=abc")
            );
            assert_eq!(
                origin.admit(&format!("{host}media/sub/a.wav")),
                Ok("/media/sub/a.wav")
            );
            assert!(!origin.secured());
            for bad in [
                "http://10.0.0.3:8095/media/a.wav",
                "http://[fd00::3]:8095/media/a.wav",
                "http://10.0.0.2:8096/media/a.wav",
                "http://[fd00::2]:8096/media/a.wav",
                "http://10.0.0.2/media/a.wav",
                "http://[::ffff:10.0.0.2]:8095/media/a.wav",
                "http://127.0.0.1:8095/media/a.wav",
                "https://10.0.0.2:8095/media/a.wav",
                "https://[fd00::2]:8095/media/a.wav",
                "http://10.0.0.2:8095/other/a.wav",
                "http://10.0.0.2:8095/medi/a.wav",
                "http://10.0.0.2:8095/mediax/a.wav",
                "http://10.0.0.2:8095/media",
                "http://10.0.0.2:8095/",
                "http://10.0.0.2:8095/media/../a.wav",
                "http://10.0.0.2:8095/media/%2e%2e/a.wav",
                "http://10.0.0.2:8095/media/%2fa.wav",
                "http://10.0.0.2:8095/media/a.wav#f",
                "http://10.0.0.2:8095/media//a.wav",
                "http://user@10.0.0.2:8095/media/a.wav",
                "http://10.0.0.2:8095@10.0.0.3:8095/media/a.wav",
                "http://10.0.0.2:8095/media/a b.wav",
            ] {
                assert_eq!(
                    origin.admit(bad),
                    Err(Refusal::NotApproved),
                    "{text}: {bad}"
                );
            }
        }
    }

    fn held(head: &'static [u8], body: Vec<u8>) -> (Script, mpsc::Sender<()>) {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            s.write_all(head).unwrap();
            s.write_all(&body).unwrap();
            let _ = release.recv_timeout(Duration::from_secs(5));
        });
        (script, hold)
    }

    fn opened(addr: SocketAddr, limits: Limits) -> Body {
        fetch(
            &origin(addr),
            "/announce/a.wav",
            limits,
            None,
            Arc::new(AtomicBool::new(false)),
            &Order::now(),
        )
        .unwrap()
    }

    #[test]
    fn speech_gets_half_a_minute_for_its_first_sound() {
        assert_eq!(Limits::speech().response, Duration::from_secs(30));
        assert_eq!(Limits::speech().stall, Duration::from_secs(5));
        assert_eq!(Limits::speech().connect, Limits::default().connect);
    }

    #[test]
    fn the_receive_buffer_is_bounded_for_speech_and_for_media() {
        assert_eq!(Limits::default().receive, 64 * 1024);
        assert_eq!(Limits::media().receive, 196_608);
        assert_eq!(Limits::media().response, Duration::from_secs(25));
        assert_eq!(Limits::media().stall, Duration::from_secs(15));
        for expected in [Limits::default().receive, Limits::media().receive] {
            let (script, hold) = held(b"HTTP/1.1 200 OK\r\n\r\n", Vec::new());
            let limits = Limits {
                receive: expected,
                ..quick()
            };
            let body = opened(script.addr, limits);
            let capacity = body.capacity();
            assert!(capacity > 0, "{expected}: the buffer cannot be read back");
            assert!(capacity <= expected, "{expected}: {capacity}");
            drop(hold);
        }
        let (script, hold) = held(b"HTTP/1.1 200 OK\r\n\r\n", Vec::new());
        let small = Limits {
            receive: 4096,
            ..quick()
        };
        let capacity = opened(script.addr, small).capacity();
        assert!(
            capacity > 0 && capacity < Limits::default().receive,
            "{capacity}"
        );
        drop(hold);
    }

    #[test]
    fn within_ends_a_silent_peer_at_its_deadline_with_the_given_refusal() {
        for kind in [Refusal::Stalled, Refusal::ResponseTimeout] {
            let (script, hold) = held(b"HTTP/1.1 200 OK\r\n\r\nsome", Vec::new());
            let mut body = opened(script.addr, quick());
            let mut four = [0u8; 4];
            body.read_exact(&mut four).unwrap();
            let started = Instant::now();
            body.within(started + Duration::from_millis(700), kind);
            let error = body.read(&mut four).unwrap_err();
            assert_eq!(Refusal::from_io(&error), kind);
            let elapsed = started.elapsed();
            assert!(
                elapsed >= Duration::from_millis(650) && elapsed < Duration::from_millis(1000),
                "{kind:?}: {elapsed:?}"
            );
            drop(hold);
        }
    }

    #[test]
    fn within_ends_a_trickling_peer_at_its_deadline() {
        for kind in [Refusal::Stalled, Refusal::ResponseTimeout] {
            let (hold, release) = mpsc::channel::<()>();
            let script = serve(move |mut s| {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                for _ in 0..100 {
                    if s.write_all(b"x").is_err() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                let _ = release.recv_timeout(Duration::from_secs(5));
            });
            let mut body = opened(script.addr, quick());
            let started = Instant::now();
            body.within(started + Duration::from_millis(300), kind);
            let mut sink = Vec::new();
            let error = body.read_to_end(&mut sink).unwrap_err();
            assert_eq!(Refusal::from_io(&error), kind);
            let elapsed = started.elapsed();
            assert!(
                elapsed >= Duration::from_millis(280) && elapsed < Duration::from_millis(600),
                "{kind:?}: {elapsed:?}"
            );
            assert!(
                !sink.is_empty(),
                "the bytes that arrived were not delivered"
            );
            drop(hold);
        }
    }

    #[test]
    fn within_replaces_the_stall_limit() {
        let (script, hold) = held(b"HTTP/1.1 200 OK\r\n\r\nsome", Vec::new());
        let mut body = opened(script.addr, quick());
        let mut four = [0u8; 4];
        body.read_exact(&mut four).unwrap();
        let started = Instant::now();
        body.within(
            started + Duration::from_millis(800),
            Refusal::ResponseTimeout,
        );
        let error = body.read(&mut four).unwrap_err();
        assert_eq!(Refusal::from_io(&error), Refusal::ResponseTimeout);
        assert!(started.elapsed() >= Duration::from_millis(750));
        drop(hold);
    }

    fn wait_for(mut done: impl FnMut() -> bool) {
        let limit = Instant::now() + Duration::from_secs(3);
        while !done() {
            assert!(Instant::now() < limit, "the condition never held");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_backlog_counts_what_waits_in_the_kernel_and_sees_a_closed_peer() {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            let _ = release.recv_timeout(Duration::from_secs(5));
            s.write_all(&vec![7u8; 20_000]).unwrap();
            let _ = release.recv_timeout(Duration::from_secs(5));
        });
        let mut body = opened(script.addr, quick());
        assert_eq!(
            body.backlog(),
            Backlog {
                bytes: 0,
                closed: false
            }
        );
        hold.send(()).unwrap();
        wait_for(|| body.backlog().bytes >= 20_000);
        let waiting = body.backlog();
        assert_eq!(
            waiting,
            Backlog {
                bytes: 20_000,
                closed: false
            }
        );
        let mut taken = [0u8; 100];
        body.read_exact(&mut taken).unwrap();
        assert!(taken.iter().all(|byte| *byte == 7));
        let rest = body.backlog();
        assert!(
            rest.bytes < 20_000 && rest.bytes >= 20_000 - 1024 - 100 && !rest.closed,
            "{rest:?}"
        );
        hold.send(()).unwrap();
        wait_for(|| body.backlog().closed);
        assert_eq!(
            body.backlog(),
            Backlog {
                bytes: rest.bytes,
                closed: true
            }
        );
        let mut all = Vec::new();
        body.read_to_end(&mut all).unwrap();
        assert_eq!(all.len(), 19_900);
        drop(script);
    }

    #[test]
    fn the_backlog_of_a_peer_that_closes_at_once_is_closed_and_empty() {
        let script = serve(|mut s| s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap());
        let body = opened(script.addr, quick());
        wait_for(|| body.backlog().closed);
        assert_eq!(body.backlog().bytes, 0);
    }

    fn pair(host: &str) -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind(format!("{host}:0")).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    #[test]
    fn a_peer_on_the_same_address_is_not_foreign() {
        let (client, server) = pair("127.0.0.1");
        assert!(!peer_is_foreign(&client));
        assert!(!peer_is_foreign(&server));
        if TcpListener::bind("[::1]:0").is_ok() {
            let (client, server) = pair("[::1]");
            assert!(!peer_is_foreign(&client));
            assert!(!peer_is_foreign(&server));
        }
    }

    #[test]
    fn a_peer_on_another_address_is_foreign() {
        let (client, _server) = pair("127.0.0.2");
        assert_ne!(
            client.local_addr().unwrap().ip(),
            client.peer_addr().unwrap().ip()
        );
        assert!(peer_is_foreign(&client));
    }

    #[test]
    fn a_foreign_origin_refuses_a_peer_that_is_the_local_host() {
        let script = serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\nabc");
        });
        let foreign = Origin {
            foreign: true,
            ..origin(script.addr)
        };
        let result = fetch(
            &foreign,
            "/announce/a.wav",
            quick(),
            None,
            Arc::new(AtomicBool::new(false)),
            &Order::now(),
        )
        .map(|_| ());
        assert_eq!(result, Err(Refusal::NotApproved));
        assert_eq!(script.handle.join().unwrap(), Some(String::new()));
    }

    #[test]
    fn a_foreign_origin_on_another_address_is_fetched() {
        let listener = TcpListener::bind("127.0.0.2:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let head = read_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc")
                .unwrap();
            head
        });
        let foreign = Origin {
            foreign: true,
            ..origin(addr)
        };
        let mut body = fetch(
            &foreign,
            "/announce/a.wav",
            quick(),
            None,
            Arc::new(AtomicBool::new(false)),
            &Order::now(),
        )
        .unwrap();
        let mut all = Vec::new();
        body.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"abc");
        assert!(
            handle
                .join()
                .unwrap()
                .starts_with("GET /announce/a.wav HTTP/1.1\r\n")
        );
    }

    #[test]
    fn a_cancelled_fetch_never_connects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let result = fetch(
            &origin(listener.local_addr().unwrap()),
            "/announce/a.wav",
            quick(),
            None,
            Arc::new(AtomicBool::new(true)),
            &Order::now(),
        )
        .map(|_| ());
        assert_eq!(result, Err(Refusal::Cancelled));
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}
