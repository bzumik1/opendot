use crate::{
    http_source::{Limits, Refusal, clean_path, connect, persist, split_url},
    session_time::Sample,
};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, RootCertStore,
    client::Resumption,
    crypto::{CryptoProvider, ring},
    pki_types::{
        CertificateDer, ServerName, UnixTime,
        pem::{PemObject, SectionKind},
    },
    time_provider::TimeProvider,
    version::TLS13,
};
use std::{
    fs::OpenOptions,
    io::{self, ErrorKind, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_CA_BYTES: u64 = 64 * 1024;
const MAX_AUTHORITIES: usize = 16;
const DEFAULT_PORT: u16 = 443;
const READ_SLICE: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    NoTime,
    BadTime,
    AuthorityDates,
    Expired,
    NotYetValid,
    WrongName,
    UnknownIssuer,
    Certificate,
    Handshake,
    HandshakeTimeout,
}

impl Fault {
    pub fn describe(self) -> &'static str {
        match self {
            Self::NoTime => "no time from Home Assistant",
            Self::BadTime => "invalid time from Home Assistant",
            Self::AuthorityDates => "no CA certificate is valid at this time",
            Self::Expired => "the certificate has expired",
            Self::NotYetValid => "the certificate is not valid yet",
            Self::WrongName => "the certificate is for another name",
            Self::UnknownIssuer => "the certificate is not from the chosen CA",
            Self::Certificate => "the certificate is not acceptable",
            Self::Handshake => "the TLS handshake failed",
            Self::HandshakeTimeout => "no TLS handshake in time",
        }
    }

    fn from_tls(error: &rustls::Error) -> Self {
        let rustls::Error::InvalidCertificate(reason) = error else {
            return Self::Handshake;
        };
        match reason {
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => Self::Expired,
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                Self::NotYetValid
            }
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                Self::WrongName
            }
            CertificateError::UnknownIssuer => Self::UnknownIssuer,
            _ => Self::Certificate,
        }
    }
}

impl From<Fault> for Refusal {
    fn from(fault: Fault) -> Self {
        Self::Tls(fault)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Host {
    Address(IpAddr),
    Name(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    host: Host,
    port: u16,
    authority: String,
    prefix: String,
}

impl Site {
    pub fn parse(text: &str) -> Result<Self, String> {
        let (authority, path) = split_url(text, "https://")
            .ok_or("the announcement source must be https://HOST[:PORT]/PATH/")?;
        if !path.ends_with('/') || path.contains(['?', '#']) || !clean_path(path) {
            return Err("the announcement source path must be plain and end with /".into());
        }
        let (host, port) = split_port(authority)
            .ok_or("the announcement source port must be a plain number other than 443")?;
        let host = parse_host(host)
            .ok_or("the announcement source host must be a plain lowercase name or an address")?;
        Ok(Self {
            host,
            port,
            authority: authority.to_string(),
            prefix: path.to_string(),
        })
    }

    pub fn authority(&self) -> &str {
        &self.authority
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub fn locate(
        &self,
        pins: &[Pin],
        trust: &Arc<Trust>,
    ) -> Result<(SocketAddr, Identity), String> {
        let (ip, name) = match &self.host {
            Host::Address(ip) => (*ip, ServerName::from(*ip)),
            Host::Name(name) => {
                let pin = pins
                    .iter()
                    .find(|pin| pin.name == *name)
                    .ok_or("an announcement source with a name needs --announce-address")?;
                let name = ServerName::try_from(name.clone())
                    .map_err(|_| "the announcement source host is not a usable name")?;
                (pin.ip, name)
            }
        };
        let identity = Identity {
            name,
            trust: Arc::clone(trust),
        };
        Ok((SocketAddr::new(ip, self.port), identity))
    }

    fn uses(&self, pin: &Pin) -> bool {
        matches!(&self.host, Host::Name(name) if *name == pin.name)
    }
}

fn split_port(authority: &str) -> Option<(&str, u16)> {
    let end = authority.rfind(']').map_or(0, |end| end + 1);
    let Some(colon) = authority[end..].find(':').map(|at| at + end) else {
        return Some((authority, DEFAULT_PORT));
    };
    let (host, port) = (&authority[..colon], &authority[colon + 1..]);
    if port.starts_with('0') || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port.parse().ok().filter(|port| *port != DEFAULT_PORT)?;
    Some((host, port))
}

fn parse_host(text: &str) -> Option<Host> {
    if let Some(inner) = text.strip_prefix('[') {
        let ip = address(inner.strip_suffix(']')?)?;
        return ip.is_ipv6().then_some(Host::Address(ip));
    }
    match address(text) {
        Some(ip) if ip.is_ipv4() => Some(Host::Address(ip)),
        Some(_) => None,
        None => plain_name(text).then(|| Host::Name(text.to_string())),
    }
}

fn address(text: &str) -> Option<IpAddr> {
    let ip: IpAddr = text.parse().ok()?;
    let usable = match ip {
        IpAddr::V4(v4) => !v4.is_broadcast(),
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_none() && v6.segments()[0] & 0xffc0 != 0xfe80,
    };
    (usable && !ip.is_unspecified() && !ip.is_multicast() && ip.to_string() == text).then_some(ip)
}

fn plain_name(text: &str) -> bool {
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let last = text.rsplit('.').next().unwrap_or_default();
    text.len() <= 253
        && text.split('.').all(label)
        && last.starts_with(|c: char| c.is_ascii_lowercase())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    name: String,
    ip: IpAddr,
}

impl Pin {
    pub fn parse(text: &str) -> Result<Self, String> {
        text.split_once('=')
            .filter(|(name, _)| plain_name(name))
            .and_then(|(name, ip)| {
                Some(Self {
                    name: name.to_string(),
                    ip: address(ip)?,
                })
            })
            .ok_or_else(|| "--announce-address must be NAME=ADDRESS".into())
    }
}

pub fn check_pins(pins: &[Pin], sites: &[Site]) -> Result<(), String> {
    for (index, pin) in pins.iter().enumerate() {
        if pins[..index].iter().any(|other| other.name == pin.name) {
            return Err("--announce-address gives one name twice".into());
        }
        if !sites.iter().any(|site| site.uses(pin)) {
            return Err("--announce-address names no announcement source".into());
        }
    }
    Ok(())
}

#[derive(Debug)]
struct Authority {
    der: CertificateDer<'static>,
    not_before: u64,
    not_after: u64,
}

#[derive(Debug)]
pub struct Trust(Vec<Authority>);

impl Trust {
    pub fn load(path: &Path) -> Result<Self, String> {
        let unreadable = |e: io::Error| format!("cannot read the CA file: {}", e.kind());
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(unreadable)?;
        let metadata = file.metadata().map_err(unreadable)?;
        if !metadata.is_file() {
            return Err("the CA file is not a regular file".into());
        }
        if metadata.mode() & 0o022 != 0 {
            return Err("the CA file is writable by group or others: chmod go-w it".into());
        }
        let mut pem = Vec::new();
        file.take(MAX_CA_BYTES + 1)
            .read_to_end(&mut pem)
            .map_err(unreadable)?;
        if pem.len() as u64 > MAX_CA_BYTES {
            return Err("the CA file is too large".into());
        }
        Self::parse(&pem)
    }

    pub fn parse(pem: &[u8]) -> Result<Self, String> {
        let begin = b"-----BEGIN ";
        let sections = pem.windows(begin.len()).filter(|w| w == begin).count();
        let mut authorities = Vec::new();
        for section in <(SectionKind, Vec<u8>)>::pem_slice_iter(pem) {
            let (kind, der) = section.map_err(|_| "the CA file is not valid PEM")?;
            if kind != SectionKind::Certificate {
                return Err("the CA file must hold certificates only".into());
            }
            let der = CertificateDer::from(der);
            let (not_before, not_after) =
                validity(&der).ok_or("the CA file holds a certificate that cannot be read")?;
            RootCertStore::empty()
                .add(der.clone())
                .map_err(|_| "the CA file holds a certificate that cannot be used")?;
            authorities.push(Authority {
                der,
                not_before,
                not_after,
            });
        }
        if authorities.is_empty() {
            return Err("the CA file holds no certificate".into());
        }
        if authorities.len() != sections {
            return Err("the CA file must hold certificates only".into());
        }
        if authorities.len() > MAX_AUTHORITIES {
            return Err("the CA file holds too many certificates".into());
        }
        Ok(Self(authorities))
    }

    fn roots(&self, now: u64) -> Result<RootCertStore, Fault> {
        let mut roots = RootCertStore::empty();
        for authority in &self.0 {
            if (authority.not_before..=authority.not_after).contains(&now) {
                roots
                    .add(authority.der.clone())
                    .map_err(|_| Fault::Certificate)?;
            }
        }
        if roots.is_empty() {
            return Err(Fault::AuthorityDates);
        }
        Ok(roots)
    }
}

fn element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&[tag, first], rest) = input.split_first_chunk::<2>()?;
    let (length, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if !(1..=3).contains(&count) {
            return None;
        }
        let (bytes, rest) = rest.split_at_checked(count)?;
        let length = bytes.iter().fold(0, |sum, b| sum << 8 | usize::from(*b));
        (length, rest)
    };
    let (body, rest) = rest.split_at_checked(length)?;
    Some((tag, body, rest))
}

fn sequence(input: &[u8]) -> Option<(&[u8], &[u8])> {
    element(input).and_then(|(tag, body, rest)| (tag == 0x30).then_some((body, rest)))
}

fn validity(certificate: &[u8]) -> Option<(u64, u64)> {
    let (signed, _) = sequence(sequence(certificate)?.0)?;
    let (tag, _, after_first) = element(signed)?;
    let after_serial = if tag == 0xa0 {
        element(after_first)?.2
    } else {
        after_first
    };
    let (_, after_algorithm) = sequence(after_serial)?;
    let (_, after_issuer) = sequence(after_algorithm)?;
    let (dates, _) = sequence(after_issuer)?;
    let (tag, text, rest) = element(dates)?;
    let not_before = time(tag, text)?;
    let (tag, text, _) = element(rest)?;
    Some((not_before, time(tag, text)?))
}

fn time(tag: u8, text: &[u8]) -> Option<u64> {
    let digits = text.strip_suffix(b"Z")?;
    let mut pairs = Vec::new();
    for pair in digits.chunks(2) {
        let &[tens @ b'0'..=b'9', ones @ b'0'..=b'9'] = pair else {
            return None;
        };
        pairs.push(i64::from(tens - b'0') * 10 + i64::from(ones - b'0'));
    }
    let (year, rest) = match (tag, &pairs[..]) {
        (0x17, [year, rest @ ..]) => (year + if *year < 50 { 2000 } else { 1900 }, rest),
        (0x18, [century, year, rest @ ..]) => (century * 100 + year, rest),
        _ => return None,
    };
    let &[
        month @ 1..=12,
        day @ 1..=31,
        hour @ 0..=23,
        minute @ 0..=59,
        second @ 0..=59,
    ] = rest
    else {
        return None;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day > longest {
        return None;
    }
    let shifted = year - i64::from(month <= 2);
    let era = shifted.div_euclid(400);
    let year_of_era = shifted.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = ((days * 24 + hour) * 60 + minute) * 60 + second;
    Some(u64::try_from(seconds).unwrap_or(0))
}

#[derive(Debug, Clone)]
pub struct Identity {
    name: ServerName<'static>,
    trust: Arc<Trust>,
}

impl TimeProvider for Sample {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(self.now()))
    }
}

#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

impl Identity {
    fn session(&self, sample: Sample) -> Result<ClientConnection, Fault> {
        let roots = self.trust.roots(sample.now().as_secs())?;
        let mut config = ClientConfig::builder_with_details(provider(), Arc::new(sample))
            .with_protocol_versions(&[&TLS13])
            .map_err(|_| Fault::Handshake)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.resumption = Resumption::disabled();
        ClientConnection::new(Arc::new(config), self.name.clone()).map_err(|_| Fault::Handshake)
    }
}

pub struct Stream {
    socket: TcpStream,
    session: ClientConnection,
}

impl Stream {
    pub fn open(
        addr: SocketAddr,
        identity: &Identity,
        sample: Sample,
        limits: Limits,
        cancel: &AtomicBool,
    ) -> Result<Self, Refusal> {
        let session = identity.session(sample)?;
        let socket = connect(addr, limits, cancel)?;
        socket
            .set_nodelay(true)
            .and_then(|()| socket.set_read_timeout(Some(READ_SLICE)))
            .and_then(|()| socket.set_write_timeout(Some(READ_SLICE)))
            .map_err(|_| Refusal::Io)?;
        let mut stream = Self { socket, session };
        let deadline = Instant::now() + limits.handshake;
        while stream.session.is_handshaking() {
            if cancel.load(Ordering::SeqCst) {
                return Err(Refusal::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(Fault::HandshakeTimeout.into());
            }
            match stream.flush() {
                Ok(()) => {}
                Err(e) if passing(&e) => continue,
                Err(_) => return Err(Fault::Handshake.into()),
            }
            match stream.session.read_tls(&mut stream.socket) {
                Ok(0) => return Err(Fault::Handshake.into()),
                Ok(_) => {}
                Err(e) if passing(&e) => continue,
                Err(_) => return Err(Fault::Handshake.into()),
            }
            if let Err(error) = stream.session.process_new_packets() {
                let _ = stream.flush();
                return Err(Fault::from_tls(&error).into());
            }
        }
        match stream.flush() {
            Err(e) if !passing(&e) => Err(Fault::Handshake.into()),
            _ => Ok(stream),
        }
    }

    pub fn socket(&self) -> &TcpStream {
        &self.socket
    }

    fn flush(&mut self) -> io::Result<()> {
        while self.session.wants_write() {
            self.session.write_tls(&mut self.socket)?;
        }
        Ok(())
    }

    pub fn write_all(
        &mut self,
        bytes: &[u8],
        limit: Duration,
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        self.session.writer().write_all(bytes)?;
        persist(limit, cancel, || self.flush().map(|()| true))
    }
}

impl Read for Stream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self.session.reader().read(out) {
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            done => return done,
        }
        self.session.read_tls(&mut self.socket)?;
        self.session
            .process_new_packets()
            .map_err(|_| io::Error::from(ErrorKind::InvalidData))?;
        self.flush()?;
        self.session.reader().read(out)
    }
}

fn passing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

#[cfg(all(
    test,
    any(feature = "simulated-output", not(feature = "speaker-output"))
))]
pub mod tests {
    use super::*;
    use crate::{
        announce::{
            Player, SoftwareSink,
            alarm_tests::{Alarm, due_pass, ring},
            tests::ticket,
        },
        api::tests::{KEY, NoiseClient, noise_config, start},
        http_source::{Origin, fetch},
        output::{Order, Output},
        proto::Message,
        session_time::{
            Clock, REQUEST, RESPONSE,
            tests::{NOW, answering, response, sample},
        },
        speech::Speaker,
        voice::{Mute, Voice},
        wav::tests::{header, pcm},
    };
    use base64::{Engine, engine::general_purpose::STANDARD};
    use rustls::{
        ServerConfig, ServerConnection, SignatureScheme, StreamOwned,
        pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    };
    use std::{
        net::TcpListener,
        os::fd::AsRawFd,
        path::PathBuf,
        sync::{Mutex, atomic::AtomicUsize},
        thread,
    };

    pub const AROUND_NOW: [&str; 2] = ["300101000000Z", "300401000000Z"];
    const PAST: [&str; 2] = ["260101000000Z", "270101000000Z"];
    const FUTURE: [&str; 2] = ["310101000000Z", "320101000000Z"];
    pub const LOCAL: &[u8] = &[127, 0, 0, 1];
    const NAME: &str = "ha.example";

    pub type Tls = StreamOwned<ServerConnection, TcpStream>;

    fn tlv(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        let mut out = vec![tag, 0x82];
        out.extend_from_slice(&(body.len() as u16).to_be_bytes());
        match u8::try_from(body.len()) {
            Ok(short @ 0..0x80) => out = vec![tag, short],
            Ok(long) => out = vec![tag, 0x81, long],
            Err(_) => {}
        }
        out.extend(body);
        out
    }

    fn private_key(seed: u8) -> PrivatePkcs8KeyDer<'static> {
        let mut key = vec![
            0x30, 0x2e, 2, 1, 0, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 4, 0x22, 4, 0x20,
        ];
        key.extend([seed; 32]);
        PrivatePkcs8KeyDer::from(key)
    }

    fn extension(id: u8, critical: bool, value: &[u8]) -> Vec<u8> {
        let critical: &[u8] = if critical { &[1, 1, 0xff] } else { &[] };
        let id = tlv(6, &[&[0x55, 0x1d, id]]);
        tlv(0x30, &[&id, critical, &tlv(4, &[value])])
    }

    fn certificate(
        subject: (&str, u8),
        issuer: (&str, u8),
        dates: [&str; 2],
        extension: &[u8],
    ) -> Vec<u8> {
        let name = |text: &str| {
            let part = [tlv(6, &[&[0x55, 4, 3]]), tlv(0x0c, &[text.as_bytes()])].concat();
            tlv(0x30, &[&tlv(0x31, &[&tlv(0x30, &[&part])])])
        };
        let sign = |seed| ring::sign::any_eddsa_type(&private_key(seed)).unwrap();
        let algorithm = tlv(0x30, &[&[6, 3, 0x2b, 0x65, 0x70]]);
        let dates = dates.map(|date| tlv(0x17, &[date.as_bytes()]));
        let signed = tlv(
            0x30,
            &[
                &[0xa0, 3, 2, 1, 2, 2, 1, 1],
                &algorithm,
                &name(issuer.0),
                &tlv(0x30, &[&dates[0], &dates[1]]),
                &name(subject.0),
                &sign(subject.1).public_key().unwrap(),
                &tlv(0xa3, &[&tlv(0x30, &[extension])]),
            ],
        );
        let signer = sign(issuer.1)
            .choose_scheme(&[SignatureScheme::ED25519])
            .unwrap();
        let signature = signer.sign(&signed).unwrap();
        tlv(0x30, &[&signed, &algorithm, &tlv(3, &[&[0], &signature])])
    }

    pub const CA: (&str, u8) = ("OpenDot Test CA", 1);

    pub fn authority(ca: (&str, u8), dates: [&str; 2]) -> Vec<u8> {
        certificate(ca, ca, dates, &extension(19, true, &[0x30, 3, 1, 1, 0xff]))
    }

    pub fn leaf(issuer: (&str, u8), dates: [&str; 2], name: (u8, &[u8])) -> Vec<u8> {
        let names = tlv(0x30, &[&tlv(name.0, &[name.1])]);
        certificate(("server", 9), issuer, dates, &extension(17, false, &names))
    }

    pub fn address_leaf(dates: [&str; 2]) -> Vec<u8> {
        leaf(CA, dates, (0x87, LOCAL))
    }

    fn pem(kind: &str, der: &[u8]) -> String {
        let text = STANDARD.encode(der);
        let lines: Vec<_> = text
            .as_bytes()
            .chunks(64)
            .map(|line| std::str::from_utf8(line).unwrap())
            .collect();
        let body = lines.join("\n");
        format!("-----BEGIN {kind}-----\n{body}\n-----END {kind}-----\n")
    }

    pub fn authority_pem() -> String {
        pem("CERTIFICATE", &authority(CA, AROUND_NOW))
    }

    pub fn trust(ders: &[Vec<u8>]) -> Arc<Trust> {
        let text: String = ders.iter().map(|der| pem("CERTIFICATE", der)).collect();
        Arc::new(Trust::parse(text.as_bytes()).unwrap())
    }

    fn usual_trust() -> Arc<Trust> {
        trust(&[authority(CA, AROUND_NOW)])
    }

    #[derive(Default)]
    struct Seen {
        connections: AtomicUsize,
        unanswered: Mutex<usize>,
        config: Mutex<Option<Arc<ServerConfig>>>,
        requests: Mutex<Vec<(Option<String>, String)>>,
        closed: AtomicBool,
    }

    pub struct Home {
        addr: SocketAddr,
        seen: Arc<Seen>,
    }

    fn presenting(leaf: Vec<u8>) -> Arc<ServerConfig> {
        let key = PrivateKeyDer::Pkcs8(private_key(9));
        let config = ServerConfig::builder_with_details(provider(), Arc::new(sample(NOW)))
            .with_protocol_versions(&[&TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(leaf)], key)
            .unwrap();
        Arc::new(config)
    }

    impl Drop for Home {
        fn drop(&mut self) {
            self.seen.closed.store(true, Ordering::SeqCst);
        }
    }

    impl Home {
        pub fn with(
            leaf: Vec<u8>,
            respond: impl Fn(&mut Tls, usize) -> bool + Send + 'static,
        ) -> Self {
            let asked = AtomicUsize::new(0);
            Self::serving(leaf, move |tls, _| {
                respond(tls, asked.fetch_add(1, Ordering::SeqCst))
            })
        }

        pub fn usual_origin(&self) -> Origin {
            self.origin(&usual_trust())
        }

        pub fn unanswered(&self, count: usize) {
            *self.seen.unanswered.lock().unwrap() = count;
        }

        pub fn present(&self, leaf: Vec<u8>) {
            *self.seen.config.lock().unwrap() = Some(presenting(leaf));
        }

        fn new(handle: impl Fn(TcpStream, &Seen) + Send + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let seen = Arc::new(Seen::default());
            let record = Arc::clone(&seen);
            thread::spawn(move || {
                while !record.closed.load(Ordering::SeqCst) {
                    let Ok((socket, _)) = listener.accept() else {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    record.connections.fetch_add(1, Ordering::SeqCst);
                    socket.set_nonblocking(false).unwrap();
                    let limit = Some(Duration::from_secs(3));
                    socket.set_read_timeout(limit).unwrap();
                    handle(socket, &record);
                }
            });
            Self { addr, seen }
        }

        fn serving(
            leaf: Vec<u8>,
            respond: impl Fn(&mut Tls, &str) -> bool + Send + 'static,
        ) -> Self {
            Self::slowed(leaf, Duration::ZERO, respond)
        }

        fn slowed(
            leaf: Vec<u8>,
            pause: Duration,
            respond: impl Fn(&mut Tls, &str) -> bool + Send + 'static,
        ) -> Self {
            let first = presenting(leaf);
            Self::new(move |socket, seen| {
                {
                    let mut left = seen.unanswered.lock().unwrap();
                    if *left > 0 {
                        *left -= 1;
                        return;
                    }
                }
                thread::sleep(pause);
                let config = seen.config.lock().unwrap().clone();
                let config = config.unwrap_or_else(|| Arc::clone(&first));
                let session = ServerConnection::new(config).unwrap();
                let mut tls = StreamOwned::new(session, socket);
                let mut head = Vec::new();
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") {
                    if tls.read(&mut byte).unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8(head).unwrap();
                let name = tls.conn.server_name().map(String::from);
                seen.requests.lock().unwrap().push((name, head.clone()));
                if respond(&mut tls, &head) {
                    tls.conn.send_close_notify();
                }
                let _ = tls.flush();
                let _ = tls.sock.shutdown(std::net::Shutdown::Write);
                while tls.sock.read(&mut [0; 256]).is_ok_and(|read| read > 0) {}
            })
        }

        fn sending(leaf: Vec<u8>, text: &'static str) -> Self {
            Self::serving(leaf, move |tls, _| tls.write_all(text.as_bytes()).is_ok())
        }

        pub fn connections(&self) -> usize {
            self.seen.connections.load(Ordering::SeqCst)
        }

        pub fn requests(&self) -> Vec<(Option<String>, String)> {
            self.seen.requests.lock().unwrap().clone()
        }

        pub fn origin(&self, trust: &Arc<Trust>) -> Origin {
            self.named("127.0.0.1", trust)
        }

        fn named(&self, host: &str, trust: &Arc<Trust>) -> Origin {
            let url = format!("https://{host}:{}/api/", self.addr.port());
            let pins = [Pin::parse(&format!("{NAME}=127.0.0.1")).unwrap()];
            Origin::secure(&Site::parse(&url).unwrap(), &pins, trust).unwrap()
        }

        pub fn url(&self, file: &str) -> String {
            format!("https://{}/api/{file}", self.addr)
        }
    }

    fn quick() -> Limits {
        Limits {
            stall: Duration::from_secs(1),
            response: Duration::from_secs(1),
            ..crate::http_source::tests::quick()
        }
    }

    fn at(clock: Option<Arc<Clock>>) -> Order {
        Order {
            clock,
            ..Order::now()
        }
    }

    fn get(origin: &Origin, order: &Order) -> Result<Vec<u8>, Refusal> {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut out = Vec::new();
        fetch(origin, "/api/a.wav?token=t", quick(), None, cancel, order)?
            .read_to_end(&mut out)
            .map_err(|e| Refusal::from_io(&e))?;
        Ok(out)
    }

    const TOTAL: Duration = Duration::from_secs(2);
    const SLOW_HANDSHAKE: Duration = Duration::from_millis(1200);

    fn speech_limits() -> Limits {
        Limits {
            handshake: Duration::from_secs(3),
            response: TOTAL,
            ..quick()
        }
    }

    fn talking(after: Duration) -> Home {
        Home::slowed(address_leaf(AROUND_NOW), SLOW_HANDSHAKE, move |tls, _| {
            thread::sleep(after - SLOW_HANDSHAKE);
            let mut reply = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
            reply.extend(header(48_000, 1, None));
            reply.extend(pcm(960));
            tls.write_all(&reply).is_ok()
        })
    }

    fn spoken(home: &Home) -> (bool, Duration) {
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let player = Player::new(
            vec![home.origin(&usual_trust())],
            speech_limits(),
            Box::new(SoftwareSink::default()),
            output,
            Box::new(|| false),
        );
        let ended = ticket();
        let began = Instant::now();
        player
            .speak(
                &[&home.url("a.wav")],
                at(Some(answering(NOW))),
                ended.completion(),
            )
            .unwrap();
        loop {
            if let Some(heard) = ended.played() {
                return (heard, began.elapsed());
            }
            assert!(began.elapsed() < Duration::from_secs(10), "not settled");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn speech_counts_the_handshake_and_media_does_not() {
        let home = talking(TOTAL + Duration::from_millis(600));
        let (heard, taken) = spoken(&home);
        assert!(!heard);
        assert!(
            taken >= TOTAL && taken < TOTAL + Duration::from_millis(500),
            "{taken:?}"
        );
        let origin = home.origin(&usual_trust());
        let cancel = Arc::new(AtomicBool::new(false));
        let order = at(Some(answering(NOW)));
        let mut body = fetch(&origin, "/api/a.wav", speech_limits(), None, cancel, &order).unwrap();
        assert_eq!(body.read_to_end(&mut Vec::new()).unwrap(), 44 + 960);
    }

    #[test]
    fn speech_whose_first_block_is_just_past_the_limit_is_refused() {
        let (heard, _) = spoken(&talking(TOTAL + Duration::from_millis(10)));
        assert!(!heard);
    }

    #[test]
    fn speech_whose_first_block_is_just_within_the_limit_is_heard() {
        let (heard, _) = spoken(&talking(TOTAL - Duration::from_millis(400)));
        assert!(heard);
    }

    fn get_at(origin: &Origin, now: u64) -> Result<Vec<u8>, Refusal> {
        get(origin, &at(Some(answering(now))))
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nRIFF";

    #[test]
    fn a_site_is_an_exact_https_prefix() {
        for (good, authority) in [
            ("https://192.0.2.1:8123/api/tts_proxy/", "192.0.2.1:8123"),
            ("https://ha.example/api/", "ha.example"),
            ("https://[2001:db8::1]:8123/api/", "[2001:db8::1]:8123"),
            ("https://[2001:db8::1]/api/", "[2001:db8::1]"),
        ] {
            assert_eq!(Site::parse(good).unwrap().authority(), authority);
        }
        for bad in [
            "http://192.0.2.1:8123/api/",
            "HTTPS://192.0.2.1:8123/api/",
            "https://192.0.2.1:8123/api",
            "https://192.0.2.1:8123/api/?x=/",
            "https://192.0.2.1:8123/api/../",
            "https://192.0.2.1:443/api/",
            "https://192.0.2.1:08123/api/",
            "https://192.0.2.1:/api/",
            "https://192.0.2.1:99999/api/",
            "https://192.0.2.01:8123/api/",
            "https://192.0.2/api/",
            "https://3221225985/api/",
            "https://0.0.0.0/api/",
            "https://224.0.0.1/api/",
            "https://[2001:DB8::1]/api/",
            "https://[::ffff:192.0.2.1]/api/",
            "https://[fe80::1]/api/",
            "https://2001:db8::1/api/",
            "https://HA.example/api/",
            "https://ha.example./api/",
            "https://-ha.example/api/",
            "https://*.example/api/",
            "https://user@ha.example/api/",
            "https:///api/",
        ] {
            assert!(Site::parse(bad).is_err(), "{bad}");
        }
        for bad in [
            "ha.example",
            "=192.0.2.1",
            "ha.example=",
            "ha.example=other",
            "192.0.2.1=192.0.2.2",
        ] {
            assert!(Pin::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_approved_host_scheme_and_path_are_admitted() {
        let home = Home::sending(address_leaf(AROUND_NOW), OK);
        let origin = home.origin(&usual_trust());
        let port = home.addr.port();
        assert!(origin.admit(&home.url("a.wav?token=t")).is_ok());
        for bad in [
            format!("http://127.0.0.1:{port}/api/a.wav"),
            format!("https://127.0.0.2:{port}/api/a.wav"),
            format!("https://{NAME}:{port}/api/a.wav"),
            format!("https://127.0.0.1:{port}@127.0.0.2/api/a.wav"),
            format!("https://x@127.0.0.1:{port}/api/a.wav"),
            "https://127.0.0.1/api/a.wav".into(),
            home.url("../a.wav"),
            home.url("%2e%2e/a.wav"),
            home.url("a.wav#x"),
            format!("https://127.0.0.1:{port}/apis/a.wav"),
        ] {
            assert_eq!(origin.admit(&bad), Err(Refusal::NotApproved), "{bad}");
        }
        assert_eq!(home.connections(), 0);
    }

    #[test]
    fn an_address_and_a_pinned_name_are_verified() {
        let trust = usual_trust();
        let home = Home::sending(address_leaf(AROUND_NOW), OK);
        assert_eq!(get_at(&home.origin(&trust), NOW).unwrap(), b"RIFF");
        let (name, head) = home.requests().remove(0);
        assert_eq!(name, None);
        assert!(head.starts_with("GET /api/a.wav?token=t HTTP/1.1\r\n"));
        assert!(head.contains(&format!("\r\nHost: {}\r\n", home.addr)));

        let home = Home::sending(leaf(CA, AROUND_NOW, (0x82, NAME.as_bytes())), OK);
        assert_eq!(get_at(&home.named(NAME, &trust), NOW).unwrap(), b"RIFF");
        let (name, head) = home.requests().remove(0);
        assert_eq!(name.as_deref(), Some(NAME));
        let host = format!("\r\nHost: {NAME}:{}\r\n", home.addr.port());
        assert!(head.contains(&host));
    }

    #[test]
    fn a_certificate_that_does_not_verify_is_refused() {
        let other = ("OpenDot Test CA", 2);
        let stranger = ("Another CA", 2);
        let usual = || authority(CA, AROUND_NOW);
        let cases = [
            (
                usual(),
                leaf(stranger, AROUND_NOW, (0x87, LOCAL)),
                Fault::UnknownIssuer,
            ),
            (
                usual(),
                leaf(other, AROUND_NOW, (0x87, LOCAL)),
                Fault::Certificate,
            ),
            (
                usual(),
                leaf(CA, AROUND_NOW, (0x87, &[127, 0, 0, 2])),
                Fault::WrongName,
            ),
            (
                usual(),
                leaf(CA, AROUND_NOW, (0x82, NAME.as_bytes())),
                Fault::WrongName,
            ),
            (usual(), address_leaf(PAST), Fault::Expired),
            (usual(), address_leaf(FUTURE), Fault::NotYetValid),
        ];
        for (ca, leaf, fault) in cases {
            let home = Home::sending(leaf, OK);
            let refused = get_at(&home.origin(&trust(&[ca])), NOW);
            assert_eq!(refused, Err(Refusal::Tls(fault)));
            assert!(home.requests().is_empty());
        }
        let home = Home::sending(leaf(CA, AROUND_NOW, (0x82, b"other.example")), OK);
        let refused = get_at(&home.named(NAME, &usual_trust()), NOW);
        assert_eq!(refused, Err(Refusal::Tls(Fault::WrongName)));
        assert!(home.requests().is_empty());
    }

    #[test]
    fn an_authority_outside_its_dates_is_not_used() {
        let home = Home::sending(address_leaf(AROUND_NOW), OK);
        for dates in [PAST, FUTURE] {
            let refused = get_at(&home.origin(&trust(&[authority(CA, dates)])), NOW);
            assert_eq!(refused, Err(Refusal::Tls(Fault::AuthorityDates)));
        }
        assert_eq!(home.connections(), 0);
        let mixed = trust(&[
            authority(CA, PAST),
            authority(("Another CA", 2), AROUND_NOW),
        ]);
        let refused = get_at(&home.origin(&mixed), NOW);
        assert_eq!(refused, Err(Refusal::Tls(Fault::UnknownIssuer)));
        assert!(home.requests().is_empty());
    }

    #[test]
    fn the_session_time_alone_decides() {
        let home = Home::sending(address_leaf(AROUND_NOW), OK);
        let wide = trust(&[authority(CA, ["200101000000Z", "400101000000Z"])]);
        let origin = home.origin(&wide);
        assert!(get_at(&origin, NOW).is_ok());
        let early = get_at(&origin, NOW - 365 * 86_400);
        assert_eq!(early, Err(Refusal::Tls(Fault::NotYetValid)));
        let late = get_at(&origin, NOW + 365 * 86_400);
        assert_eq!(late, Err(Refusal::Tls(Fault::Expired)));
    }

    #[test]
    fn without_a_time_nothing_is_contacted() {
        let home = Home::sending(address_leaf(AROUND_NOW), OK);
        let origin = home.origin(&usual_trust());
        let no_time = Err(Refusal::Tls(Fault::NoTime));
        assert_eq!(get(&origin, &at(None)), no_time);
        let silent = Arc::new(Clock::pair(Duration::from_millis(100)).unwrap().0);
        assert_eq!(get(&origin, &at(Some(silent))), no_time);
        assert_eq!(get_at(&origin, 60), Err(Refusal::Tls(Fault::BadTime)));
        assert_eq!(home.connections(), 0);
    }

    #[test]
    fn redirects_and_cut_streams_are_refused() {
        let trust = usual_trust();
        let elsewhere = Home::sending(address_leaf(AROUND_NOW), OK);
        let to = elsewhere.url("a.wav");
        let home = Home::serving(address_leaf(AROUND_NOW), move |tls, _| {
            write!(tls, "HTTP/1.1 302 Found\r\nLocation: {to}\r\n\r\n").is_ok()
        });
        assert_eq!(get_at(&home.origin(&trust), NOW), Err(Refusal::Redirect));
        assert_eq!((home.connections(), elsewhere.connections()), (1, 0));
        for (clean, expected) in [(true, Ok(b"RIFF".to_vec())), (false, Err(Refusal::Io))] {
            let home = Home::serving(address_leaf(AROUND_NOW), move |tls, _| {
                let _ = tls.write_all(b"HTTP/1.1 200 OK\r\n\r\nRIFF");
                clean
            });
            assert_eq!(get_at(&home.origin(&trust), NOW), expected);
        }
    }

    #[test]
    fn a_plain_server_is_refused() {
        let home = Home::new(|mut socket, _| {
            let _ = socket.read(&mut [0; 64]);
            let _ = socket.write_all(OK.as_bytes());
        });
        let refused = get_at(&home.origin(&usual_trust()), NOW);
        assert_eq!(refused, Err(Refusal::Tls(Fault::Handshake)));
    }

    fn dripping() -> Home {
        Home::new(|mut socket, seen| {
            let _ = socket.write_all(&[0x16, 3, 3, 0x3f, 0xff, 2, 0, 0x3f, 0xfb]);
            while !seen.closed.load(Ordering::SeqCst) && socket.write_all(&[3]).is_ok() {
                thread::sleep(Duration::from_millis(10));
            }
        })
    }

    fn silent() -> Home {
        Home::new(|socket, seen| {
            while !seen.closed.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(5));
            }
            drop(socket);
        })
    }

    #[test]
    fn the_handshake_deadline_holds_for_silence_and_partial_data() {
        for home in [silent(), dripping()] {
            let origin = home.origin(&usual_trust());
            let started = Instant::now();
            let refused = get_at(&origin, NOW);
            assert_eq!(refused, Err(Refusal::Tls(Fault::HandshakeTimeout)));
            let taken = started.elapsed();
            assert!(taken >= Duration::from_millis(400) && taken < Duration::from_secs(2));
        }
    }

    fn full() -> (TcpListener, Vec<TcpStream>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let addr = listener.local_addr().unwrap();
        let wait = Duration::from_millis(100);
        let held = (0..4)
            .map_while(|_| TcpStream::connect_timeout(&addr, wait).ok())
            .collect();
        (listener, held)
    }

    fn cancelled(origin: &Origin, clock: Arc<Clock>, after: Duration) {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let origin = origin.clone();
        let patient = Limits {
            connect: Duration::from_secs(10),
            handshake: Duration::from_secs(10),
            response: Duration::from_secs(10),
            stall: Duration::from_secs(10),
            receive: crate::http_source::Limits::default().receive,
        };
        let fetching = thread::spawn(move || {
            let mut body = fetch(&origin, "/api/a.wav", patient, None, stop, &at(Some(clock)))?;
            let read = body.read_to_end(&mut Vec::new());
            read.map_err(|e| Refusal::from_io(&e))
        });
        thread::sleep(after);
        assert!(!fetching.is_finished());
        let started = Instant::now();
        cancel.store(true, Ordering::SeqCst);
        assert_eq!(fetching.join().unwrap(), Err(Refusal::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn stop_ends_every_stage() {
        let trust = usual_trust();
        let wait = Duration::from_millis(150);
        let (listener, held) = full();
        let url = format!("https://{}/api/", listener.local_addr().unwrap());
        let origin = Origin::secure(&Site::parse(&url).unwrap(), &[], &trust).unwrap();
        assert_eq!(get_at(&origin, NOW), Err(Refusal::Connect));
        cancelled(&origin, answering(NOW), wait);
        drop((listener, held));
        let unanswered = Arc::new(Clock::pair(Duration::from_secs(10)).unwrap().0);
        let stages = [
            silent(),
            dripping(),
            Home::serving(address_leaf(AROUND_NOW), |tls, _| {
                let _ = tls.write_all(b"HTTP/1.1 200 OK\r\n\r\nRIFF");
                let _ = tls.flush();
                while tls.sock.read(&mut [0; 64]).is_ok_and(|read| read > 0) {}
                true
            }),
        ];
        cancelled(&stages[0].origin(&trust), unanswered, wait);
        assert_eq!(stages[0].connections(), 0);
        for home in &stages {
            cancelled(&home.origin(&trust), answering(NOW), wait);
            assert_eq!(home.connections(), 1);
        }
    }

    fn alarm_over(origin: Origin, url: String, clock: Arc<Clock>, stage: &str) {
        let limits = Limits {
            connect: Duration::from_secs(10),
            handshake: Duration::from_secs(10),
            response: Duration::from_secs(30),
            ..Limits::speech()
        };
        let alarm = Alarm::new(vec![origin], limits);
        alarm.engaged.store(true, Ordering::SeqCst);
        let speech = ticket();
        alarm
            .player
            .speak(&[&url], at(Some(clock)), speech.completion())
            .unwrap();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(speech.played(), None, "{stage}");
        ring(&alarm.timers);
        let due = due_pass(&alarm.timers, None);
        alarm.pass_after_due(0, due, stage);
        assert_eq!(speech.played(), Some(false), "{stage}");
    }

    #[test]
    fn an_alarm_is_in_time_over_a_clock_that_does_not_answer() {
        let home = Home::sending(address_leaf(AROUND_NOW), OK);
        let unanswered = Arc::new(Clock::pair(Duration::from_secs(10)).unwrap().0);
        let origin = home.origin(&usual_trust());
        alarm_over(origin, home.url("a.wav"), unanswered, "https clock");
        assert_eq!(home.connections(), 0);
    }

    #[test]
    fn an_alarm_is_in_time_over_a_connect_that_hangs() {
        let (listener, held) = full();
        let url = format!("https://{}/api/", listener.local_addr().unwrap());
        let origin = Origin::secure(&Site::parse(&url).unwrap(), &[], &usual_trust()).unwrap();
        alarm_over(
            origin,
            format!("{url}a.wav"),
            answering(NOW),
            "https connect",
        );
        drop((listener, held));
    }

    #[test]
    fn an_alarm_is_in_time_over_a_handshake_that_hangs() {
        for (home, stage) in [
            (silent(), "https handshake"),
            (dripping(), "https dripping"),
        ] {
            let origin = home.origin(&usual_trust());
            alarm_over(origin, home.url("a.wav"), answering(NOW), stage);
            assert_eq!(home.connections(), 1);
        }
    }

    #[test]
    fn an_alarm_is_in_time_over_a_head_that_does_not_come() {
        let home = Home::serving(address_leaf(AROUND_NOW), |tls, _| {
            while tls.sock.read(&mut [0; 64]).is_ok_and(|read| read > 0) {}
            true
        });
        let origin = home.origin(&usual_trust());
        alarm_over(origin, home.url("a.wav"), answering(NOW), "https head");
        assert_eq!(home.requests().len(), 1);
    }

    #[test]
    fn a_ca_file_holds_readable_certificates_only() {
        let ca = authority(CA, AROUND_NOW);
        let good = authority_pem();
        let key = pem("PRIVATE KEY", private_key(1).secret_pkcs8_der());
        assert_eq!(Trust::parse(good.repeat(2).as_bytes()).unwrap().0.len(), 2);
        for bad in [
            String::new(),
            "text".into(),
            key.clone(),
            good.clone() + &key,
            good.clone() + "-----BEGIN SOMETHING-----\nAAAA\n-----END SOMETHING-----\n",
            good.clone() + "-----BEGIN CERTIFICATE-----\nAAAA\n",
            pem("CERTIFICATE", &ca[..ca.len() - 1]),
            pem("CERTIFICATE", b"0"),
            good.repeat(17),
        ] {
            let refused = Trust::parse(bad.as_bytes()).unwrap_err();
            assert!(!refused.contains("AAAA"), "{refused}");
        }
        let path = temporary("ca");
        std::fs::write(&path, &good).unwrap();
        let chmod = |mode| {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
            std::fs::set_permissions(&path, mode).unwrap();
        };
        chmod(0o644);
        assert!(Trust::load(&path).is_ok());
        chmod(0o664);
        assert!(Trust::load(&path).unwrap_err().contains("writable"));
        chmod(0o644);
        let link = temporary("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Trust::load(&link).is_err());
        std::fs::write(&path, good + &"#".repeat(MAX_CA_BYTES as usize)).unwrap();
        assert_eq!(Trust::load(&path).unwrap_err(), "the CA file is too large");
        assert!(Trust::load(&std::env::temp_dir()).is_err());
        std::fs::remove_file(&link).unwrap();
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn certificate_dates_are_read_exactly() {
        for (tag, text, expected) in [
            (0x17, "300317174640Z", Some(NOW)),
            (0x17, "700101000000Z", Some(0)),
            (0x17, "500101000000Z", Some(0)),
            (0x17, "240229120000Z", Some(1_709_208_000)),
            (0x18, "20500101000000Z", Some(2_524_608_000)),
            (0x18, "99991231235959Z", Some(253_402_300_799)),
            (0x17, "301317174640Z", None),
            (0x17, "300431000000Z", None),
            (0x17, "250229000000Z", None),
            (0x18, "21000229000000Z", None),
            (0x18, "20000229000000Z", Some(951_782_400)),
            (0x17, "3003171746Z", None),
            (0x17, "300317174640", None),
            (0x17, "300317174640+0100", None),
            (0x17, "30031717464xZ", None),
            (0x16, "300317174640Z", None),
        ] {
            assert_eq!(time(tag, text.as_bytes()), expected, "{text}");
        }
        let dates = validity(&authority(CA, AROUND_NOW)).unwrap();
        assert_eq!(dates, (1_893_456_000, 1_901_232_000));
    }

    fn temporary(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("opendot-https-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    const HELLO: u16 = 1;
    const PING: u16 = 7;
    const PONG: u32 = 8;
    const COMMAND: u16 = 65;
    const SUBSCRIBE_VOICE: u16 = 89;
    const RUN: u16 = 91;
    const EVENT: u16 = 92;
    const AUDIO: u32 = 106;
    const ANNOUNCE: u16 = 119;
    const FINISHED: u32 = 120;

    struct Device {
        addr: SocketAddr,
        voice: Arc<Voice>,
        output: Arc<Output>,
        capture: PathBuf,
    }

    impl Drop for Device {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.capture);
        }
    }

    impl Device {
        fn new(name: &str, origin: Origin) -> Self {
            let (voice, output) = (Arc::new(Voice::synthetic()), Arc::new(Output::default()));
            output.set_percent(100, "test");
            voice.set_mute(Mute::Off);
            let capture = temporary(name);
            let mut config = noise_config();
            config.voice = Some(Arc::clone(&voice));
            config.output = Some(Arc::clone(&output));
            let player = crate::simulated_announcer(
                vec![origin],
                Vec::new(),
                Some(&capture),
                Arc::clone(&output),
                Some(Arc::clone(&voice)),
                crate::OutputRoute::Software,
            );
            config.player = Some(player.unwrap());
            Self {
                addr: start(config),
                voice,
                output,
                capture,
            }
        }

        fn connect(&self) -> NoiseClient {
            let mut client = NoiseClient::connect(self.addr);
            client.handshake(KEY).unwrap();
            client.send(HELLO, &[]);
            client.expect(2);
            client
        }

        fn subscribed(&self) -> NoiseClient {
            let mut client = self.connect();
            let request = Message::default().bool(1, true).uint(2, 4);
            client.send(SUBSCRIBE_VOICE, &request.into_bytes());
            sync(&mut client);
            client
        }

        fn captured(&self) -> Vec<u8> {
            std::fs::read(&self.capture).unwrap()
        }
    }

    fn sync(client: &mut NoiseClient) {
        client.send(PING, &[]);
        client.expect(PONG);
    }

    fn serve_wav(audio: Vec<u8>) -> Home {
        Home::serving(address_leaf(AROUND_NOW), move |tls, _| {
            let size = Some(audio.len() as u32);
            let parts: [&[u8]; 3] = [b"HTTP/1.1 200 OK\r\n\r\n", &header(48_000, 1, size), &audio];
            tls.write_all(&parts.concat()).is_ok()
        })
    }

    fn announce(client: &mut NoiseClient, media: &str, before: &str) {
        let request = Message::default().string(1, media).string(3, before);
        client.send(ANNOUNCE, &request.into_bytes());
    }

    fn finish(client: &mut NoiseClient, now: u64) -> (usize, Vec<u8>) {
        let mut asked = 0;
        loop {
            match client.receive().expect("connection closed") {
                (REQUEST, payload) => {
                    assert!(payload.is_empty());
                    asked += 1;
                    client.send(RESPONSE as u16, &response(now as u32));
                }
                (FINISHED, payload) => return (asked, payload),
                (kind, _) => panic!("message {kind}"),
            }
        }
    }

    #[test]
    fn an_announcement_asks_its_own_session_for_the_time_and_ends_after_the_sound() {
        let audio = pcm(9600);
        let home = serve_wav(audio.clone());
        let device = Device::new("announce", home.origin(&usual_trust()));
        let mut client = device.subscribed();
        let mut foreign = device.connect();
        client.send(RESPONSE as u16, &response(NOW as u32));
        announce(&mut client, &home.url("b.wav"), &home.url("a.wav"));
        assert!(client.expect(REQUEST).is_empty());
        foreign.send(RESPONSE as u16, &response(NOW as u32));
        sync(&mut foreign);
        sync(&mut client);
        assert_eq!(home.connections(), 0);
        let started = Instant::now();
        client.send(RESPONSE as u16, &response(NOW as u32));
        assert_eq!(finish(&mut client, NOW), (1, vec![8, 1]));
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert!(!device.output.playing());
        assert_eq!(device.captured(), [audio.clone(), audio].concat());
        let heads: Vec<_> = home.requests().into_iter().map(|(_, head)| head).collect();
        assert!(heads[0].starts_with("GET /api/a.wav ") && heads[1].starts_with("GET /api/b.wav "));
        sync(&mut foreign);
    }

    #[test]
    fn a_wrong_time_or_a_lost_session_refuses_the_announcement() {
        let home = serve_wav(pcm(960));
        let device = Device::new("refused", home.origin(&usual_trust()));
        let mut client = device.subscribed();
        for wrong in [NOW + 365 * 86_400, 60] {
            announce(&mut client, &home.url("a.wav"), "");
            assert_eq!(finish(&mut client, wrong), (1, vec![]));
        }
        announce(&mut client, &home.url("a.wav"), "");
        client.expect(REQUEST);
        drop(client);
        thread::sleep(Duration::from_millis(300));
        assert_eq!(home.connections(), 0);
        let mut client = device.subscribed();
        client.send(RESPONSE as u16, &response(NOW as u32));
        announce(&mut client, &home.url("a.wav"), "");
        assert_eq!(finish(&mut client, NOW), (1, vec![8, 1]));
        assert_eq!(home.requests().len(), 1);
    }

    #[test]
    fn the_media_player_and_a_spoken_answer_use_the_same_path() {
        let audio = pcm(960);
        let home = serve_wav(audio.clone());
        let device = Device::new("paths", home.origin(&usual_trust()));
        let mut client = device.subscribed();
        let command = Message::default()
            .fixed32(1, 0x1ddc_4c7a)
            .bool(6, true)
            .string(7, &home.url("media.wav"))
            .bool(8, true)
            .bool(9, true);
        client.send(COMMAND, &command.into_bytes());
        client.expect(REQUEST);
        client.send(RESPONSE as u16, &response(NOW as u32));
        let started = Instant::now();
        while home.requests().is_empty() || device.output.playing() {
            assert!(started.elapsed() < Duration::from_secs(3), "not played");
            thread::sleep(Duration::from_millis(2));
        }
        assert!(device.captured().ends_with(&audio));

        device.voice.start(1).unwrap();
        client.expect(90);
        client.send(RUN, &[]);
        client.expect(AUDIO);
        client.expect(AUDIO);
        let url = home.url("answer.wav");
        for (kind, name, value) in [(7, "text", "words"), (8, "url", &*url), (2, "", "")] {
            let data = Message::default().string(1, name).string(2, value);
            let event = Message::default()
                .uint(1, kind)
                .bytes(2, &data.into_bytes());
            client.send(EVENT, &event.into_bytes());
        }
        assert_eq!(finish(&mut client, NOW), (1, vec![8, 1]));
        assert!(device.captured().ends_with(&audio));
        let heads: Vec<_> = home.requests().into_iter().map(|(_, head)| head).collect();
        assert!(heads[0].starts_with("GET /api/media.wav "));
        assert!(heads[1].starts_with("GET /api/answer.wav "));
    }

    #[test]
    fn plain_media_through_the_https_source_asks_for_the_time_and_plays_without_a_cue() {
        let audio = pcm(9600);
        let home = serve_wav(audio.clone());
        let device = Device::new("plain-media", home.origin(&usual_trust()));
        let mut client = device.subscribed();
        let command = Message::default()
            .fixed32(1, 0x1ddc_4c7a)
            .bool(6, true)
            .string(7, &home.url("media.wav"));
        client.send(COMMAND, &command.into_bytes());
        assert!(client.expect(REQUEST).is_empty());
        client.send(RESPONSE as u16, &response(NOW as u32));
        let started = Instant::now();
        while device.captured() != audio {
            assert!(started.elapsed() < Duration::from_secs(5), "not captured");
            thread::sleep(Duration::from_millis(5));
        }
        while device.output.playing() {
            assert!(started.elapsed() < Duration::from_secs(5), "not ended");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(home.requests().len(), 1);
        assert!(home.requests()[0].1.starts_with("GET /api/media.wav "));
        sync(&mut client);
    }

    #[test]
    fn plaintext_sessions_are_never_asked_for_the_time() {
        let mut config = noise_config();
        config.encryption = None;
        let home = serve_wav(pcm(960));
        let origin = home.origin(&usual_trust());
        let output = Arc::new(Output::default());
        let player = crate::simulated_announcer(
            vec![origin],
            Vec::new(),
            None,
            Arc::clone(&output),
            None,
            crate::OutputRoute::Software,
        )
        .unwrap();
        config.output = Some(output);
        config.player = Some(player);
        assert_eq!(
            crate::api::Server::bind("127.0.0.1:0".parse().unwrap(), config).err(),
            Some(crate::api::OUTPUT_NEEDS_KEY.to_string())
        );
    }
}
