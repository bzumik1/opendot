use crate::api::{Identity, PROJECT_NAME};
use std::{
    ffi::CStr,
    io::{self, ErrorKind},
    mem,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    os::fd::{AsRawFd, FromRawFd, RawFd},
    ptr, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const DEFAULT_LISTEN: &str = "0.0.0.0:5353";

const PORT: u16 = 5353;
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const SERVICE: &str = "_esphomelib._tcp.local";
const SERVICES: &str = "_services._dns-sd._udp.local";
const NOISE: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
const TYPE_NSEC: u16 = 47;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
const CLASS_ANY: u16 = 255;
const CACHE_FLUSH: u16 = 0x8000;
const RESPONSE_FLAGS: u16 = 0x8400;

const HOST_TTL: u32 = 120;
const SERVICE_TTL: u32 = 4500;
const LEGACY_TTL: u32 = 10;

const MAX_QUESTIONS: usize = 256;
const MAX_LEGACY_QUESTIONS: usize = 32;
const MAX_POINTERS: usize = 16;
const MAX_NAME: usize = 255;
const ANNOUNCEMENT_GAPS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(180),
    Duration::from_secs(600),
];
const TICK: Duration = Duration::from_secs(1);
const RATE_LIMIT: Duration = Duration::from_secs(1);
const SHARED_DELAY_MS: u64 = 20;
const SHARED_SPREAD_MS: u64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    pub address: Ipv4Addr,
    pub netmask: Ipv4Addr,
}

impl Network {
    fn contains(&self, ip: Ipv4Addr) -> bool {
        let mask = u32::from(self.netmask);
        u32::from(self.address) & mask == u32::from(ip) & mask
    }
}

pub fn interface_network(interface: &str) -> Option<Network> {
    let mut list: *mut libc::ifaddrs = ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return None;
    }
    let running = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_uint;
    let mut found = None;
    let mut cursor = list;
    while !cursor.is_null() {
        let entry = unsafe { &*cursor };
        cursor = entry.ifa_next;
        if entry.ifa_addr.is_null()
            || entry.ifa_netmask.is_null()
            || entry.ifa_flags & running != running
            || unsafe { CStr::from_ptr(entry.ifa_name) }.to_bytes() != interface.as_bytes()
            || i32::from(unsafe { (*entry.ifa_addr).sa_family }) != libc::AF_INET
        {
            continue;
        }
        let address = unsafe { &*(entry.ifa_addr as *const libc::sockaddr_in) };
        let netmask = unsafe { &*(entry.ifa_netmask as *const libc::sockaddr_in) };
        found = Some(Network {
            address: Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr)),
            netmask: Ipv4Addr::from(u32::from_be(netmask.sin_addr.s_addr)),
        });
        break;
    }
    unsafe { libc::freeifaddrs(list) };
    found
}

#[derive(Debug, Clone)]
pub struct Advert {
    node: String,
    port: u16,
    txt: Vec<String>,
}

impl Advert {
    pub fn new(identity: &Identity, port: u16) -> Self {
        let txt = vec![
            format!("friendly_name={}", identity.name),
            format!("mac={}", identity.mac.compact()),
            format!("api_encryption={NOISE}"),
            "network=wifi".into(),
            "board=cannoli".into(),
            format!("project_name={PROJECT_NAME}"),
            format!("project_version={}", env!("CARGO_PKG_VERSION")),
        ];
        Self {
            node: identity.name.clone(),
            port,
            txt,
        }
    }

    pub fn instance(&self) -> String {
        format!("{}.{SERVICE}", self.node)
    }

    fn host(&self) -> String {
        format!("{}.local", self.node)
    }

    fn services_ptr(&self) -> Record {
        Record::shared(SERVICES, TYPE_PTR, name_bytes(SERVICE))
    }

    fn ptr(&self) -> Record {
        Record::shared(SERVICE, TYPE_PTR, name_bytes(&self.instance()))
    }

    fn srv(&self) -> Record {
        let mut data = vec![0, 0, 0, 0];
        data.extend_from_slice(&self.port.to_be_bytes());
        data.extend(name_bytes(&self.host()));
        Record::unique(&self.instance(), TYPE_SRV, HOST_TTL, data)
    }

    fn text(&self) -> Record {
        let mut data = Vec::new();
        for entry in &self.txt {
            let bytes = &entry.as_bytes()[..entry.len().min(255)];
            data.push(bytes.len() as u8);
            data.extend_from_slice(bytes);
        }
        Record::unique(&self.instance(), TYPE_TXT, SERVICE_TTL, data)
    }

    fn a(&self, address: Ipv4Addr) -> Record {
        Record::unique(&self.host(), TYPE_A, HOST_TTL, address.octets().to_vec())
    }

    fn nothing_but_a(&self) -> Record {
        let mut data = name_bytes(&self.host());
        data.extend([0, 1, 0x80 >> TYPE_A]);
        Record::unique(&self.host(), TYPE_NSEC, HOST_TTL, data)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    name: String,
    kind: u16,
    unique: bool,
    ttl: u32,
    data: Vec<u8>,
}

impl Record {
    fn shared(name: &str, kind: u16, data: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            kind,
            unique: false,
            ttl: SERVICE_TTL,
            data,
        }
    }

    fn unique(name: &str, kind: u16, ttl: u32, data: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            kind,
            unique: true,
            ttl,
            data,
        }
    }
}

fn name_bytes(name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len() + 2);
    for label in name.split('.').filter(|label| !label.is_empty()) {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out
}

#[derive(Debug, PartialEq, Eq)]
struct Question {
    name: String,
    kind: u16,
    unicast: bool,
}

#[derive(Debug)]
struct Query {
    id: u16,
    questions: Vec<Question>,
}

fn read_u16(packet: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*packet.get(at)?, *packet.get(at + 1)?]))
}

fn read_name(packet: &[u8], start: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut at = start;
    let mut end = None;
    let mut pointers = 0;
    loop {
        let len = *packet.get(at)? as usize;
        match len {
            0 => break,
            1..=63 => {
                let label = packet.get(at + 1..at + 1 + len)?;
                if label.contains(&b'.') || !label.is_ascii() {
                    return None;
                }
                if !name.is_empty() {
                    name.push('.');
                }
                name.extend(label.iter().map(|b| b.to_ascii_lowercase() as char));
                if name.len() > MAX_NAME {
                    return None;
                }
                at += 1 + len;
            }
            0xc0..=0xff => {
                pointers += 1;
                if pointers > MAX_POINTERS {
                    return None;
                }
                let target = (read_u16(packet, at)? & 0x3fff) as usize;
                end.get_or_insert(at + 2);
                at = target;
            }
            _ => return None,
        }
    }
    Some((name, end.unwrap_or(at + 1)))
}

fn parse_query(packet: &[u8], legacy: bool) -> Option<Query> {
    let id = read_u16(packet, 0)?;
    let flags = read_u16(packet, 2)?;
    if flags & 0x8000 != 0 || (flags >> 11) & 0x0f != 0 {
        return None;
    }
    let count = read_u16(packet, 4)? as usize;
    let limit = if legacy {
        MAX_LEGACY_QUESTIONS
    } else {
        MAX_QUESTIONS
    };
    if count == 0 || count > limit {
        return None;
    }
    let mut at = 12;
    let mut questions = Vec::with_capacity(count);
    for _ in 0..count {
        let (name, next) = read_name(packet, at)?;
        let kind = read_u16(packet, next)?;
        let class = read_u16(packet, next + 2)?;
        at = next + 4;
        if matches!(class & 0x7fff, CLASS_IN | CLASS_ANY) {
            questions.push(Question {
                name,
                kind,
                unicast: class & 0x8000 != 0,
            });
        }
    }
    Some(Query { id, questions })
}

fn wants(kind: u16, wanted: u16) -> bool {
    kind == wanted || kind == TYPE_ANY
}

fn dedup(records: Vec<Record>, skip: &[Record]) -> Vec<Record> {
    let mut out: Vec<Record> = Vec::new();
    for record in records {
        if !skip.contains(&record) && !out.contains(&record) {
            out.push(record);
        }
    }
    out
}

fn select(
    advert: &Advert,
    address: Ipv4Addr,
    query: &Query,
    legacy: bool,
) -> (Vec<Record>, Vec<Record>) {
    let instance = advert.instance().to_ascii_lowercase();
    let host = advert.host().to_ascii_lowercase();
    let mut answers = Vec::new();
    let mut additionals = Vec::new();
    for question in &query.questions {
        let kind = question.kind;
        if question.name == SERVICES && wants(kind, TYPE_PTR) {
            answers.push(advert.services_ptr());
        } else if question.name == SERVICE && wants(kind, TYPE_PTR) {
            answers.push(advert.ptr());
            additionals.extend([advert.srv(), advert.text(), advert.a(address)]);
        } else if question.name == instance {
            if wants(kind, TYPE_SRV) {
                answers.push(advert.srv());
                additionals.push(advert.a(address));
            }
            if wants(kind, TYPE_TXT) {
                answers.push(advert.text());
            }
        } else if question.name == host {
            if wants(kind, TYPE_A) {
                answers.push(advert.a(address));
            } else if !legacy {
                answers.push(advert.nothing_but_a());
            }
        }
    }
    let answers = dedup(answers, &[]);
    let additionals = dedup(additionals, &answers);
    (answers, additionals)
}

#[cfg(test)]
fn answer(advert: &Advert, address: Ipv4Addr, query: &Query, legacy: bool) -> Option<Vec<u8>> {
    let (answers, additionals) = select(advert, address, query, legacy);
    if answers.is_empty() {
        return None;
    }
    let questions = if legacy { &query.questions[..] } else { &[] };
    let id = if legacy { query.id } else { 0 };
    Some(encode(id, questions, &answers, &additionals, legacy))
}

#[derive(Default)]
struct Limiter {
    sent: Vec<(Record, Instant)>,
}

impl Limiter {
    fn allowed(&self, record: &Record, now: Instant) -> bool {
        self.sent
            .iter()
            .all(|(sent, at)| sent != record || now.duration_since(*at) >= RATE_LIMIT)
    }

    fn admit(&self, records: Vec<Record>, now: Instant) -> Vec<Record> {
        records
            .into_iter()
            .filter(|record| self.allowed(record, now))
            .collect()
    }

    fn record(&mut self, records: &[Record], now: Instant) {
        self.sent
            .retain(|(sent, at)| now.duration_since(*at) < RATE_LIMIT && !records.contains(sent));
        self.sent
            .extend(records.iter().map(|record| (record.clone(), now)));
    }
}

struct Delayed {
    due: Instant,
    answers: Vec<Record>,
    additionals: Vec<Record>,
}

fn shared_delay() -> Duration {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    Duration::from_millis(SHARED_DELAY_MS + u64::from(nanos) % (SHARED_SPREAD_MS + 1))
}

fn announcement(advert: &Advert, address: Ipv4Addr) -> Vec<Record> {
    vec![
        advert.services_ptr(),
        advert.ptr(),
        advert.srv(),
        advert.text(),
        advert.a(address),
    ]
}

fn encode(
    id: u16,
    questions: &[Question],
    answers: &[Record],
    additionals: &[Record],
    legacy: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    for value in [
        id,
        RESPONSE_FLAGS,
        questions.len() as u16,
        answers.len() as u16,
        0,
        additionals.len() as u16,
    ] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    for question in questions {
        out.extend(name_bytes(&question.name));
        out.extend_from_slice(&question.kind.to_be_bytes());
        out.extend_from_slice(&CLASS_IN.to_be_bytes());
    }
    for record in answers.iter().chain(additionals) {
        let (class, ttl) = if legacy {
            (CLASS_IN, record.ttl.min(LEGACY_TTL))
        } else if record.unique {
            (CLASS_IN | CACHE_FLUSH, record.ttl)
        } else {
            (CLASS_IN, record.ttl)
        };
        out.extend(name_bytes(&record.name));
        out.extend_from_slice(&record.kind.to_be_bytes());
        out.extend_from_slice(&class.to_be_bytes());
        out.extend_from_slice(&ttl.to_be_bytes());
        out.extend_from_slice(&(record.data.len() as u16).to_be_bytes());
        out.extend_from_slice(&record.data);
    }
    out
}

fn set_option<T>(fd: RawFd, level: libc::c_int, name: libc::c_int, value: &T) -> io::Result<()> {
    let result = unsafe {
        libc::setsockopt(
            fd,
            level,
            name,
            (value as *const T).cast(),
            mem::size_of::<T>() as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn bind_shared(listen: SocketAddr) -> io::Result<UdpSocket> {
    let SocketAddr::V4(listen) = listen else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "mDNS listens on IPv4 only",
        ));
    };
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let socket = unsafe { UdpSocket::from_raw_fd(fd) };
    let one: libc::c_int = 1;
    set_option(fd, libc::SOL_SOCKET, libc::SO_REUSEADDR, &one)?;
    #[cfg(not(target_os = "linux"))]
    set_option(fd, libc::SOL_SOCKET, libc::SO_REUSEPORT, &one)?;
    set_option(fd, libc::IPPROTO_IP, libc::IP_PKTINFO, &one)?;
    let mut address: libc::sockaddr_in = unsafe { mem::zeroed() };
    address.sin_family = libc::AF_INET as libc::sa_family_t;
    address.sin_port = listen.port().to_be();
    address.sin_addr = libc::in_addr {
        s_addr: u32::from(*listen.ip()).to_be(),
    };
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    {
        address.sin_len = mem::size_of::<libc::sockaddr_in>() as u8;
    }
    let bound = unsafe {
        libc::bind(
            fd,
            (&address as *const libc::sockaddr_in).cast(),
            mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    if bound != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket)
}

fn receive_with_destination(
    socket: &UdpSocket,
    buffer: &mut [u8],
) -> io::Result<(usize, SocketAddrV4, Option<Ipv4Addr>)> {
    let mut source: libc::sockaddr_in = unsafe { mem::zeroed() };
    let mut control = [0u64; 8];
    let mut data = libc::iovec {
        iov_base: buffer.as_mut_ptr().cast(),
        iov_len: buffer.len(),
    };
    let mut message: libc::msghdr = unsafe { mem::zeroed() };
    message.msg_name = (&raw mut source).cast();
    message.msg_namelen = mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
    message.msg_iov = &raw mut data;
    message.msg_iovlen = 1;
    message.msg_controllen = mem::size_of_val(&control) as _;
    message.msg_control = (&raw mut control).cast();
    let length = unsafe { libc::recvmsg(socket.as_raw_fd(), &raw mut message, 0) };
    if length < 0 {
        return Err(io::Error::last_os_error());
    }
    let header = unsafe { libc::CMSG_FIRSTHDR(&raw const message) };
    let destination = unsafe { header.as_ref() }
        .filter(|found| found.cmsg_level == libc::IPPROTO_IP && found.cmsg_type == libc::IP_PKTINFO)
        .map(|_| unsafe { ptr::read_unaligned(libc::CMSG_DATA(header).cast::<libc::in_pktinfo>()) })
        .map(|info| Ipv4Addr::from(u32::from_be(info.ipi_addr.s_addr)));
    let source = SocketAddrV4::new(
        Ipv4Addr::from(u32::from_be(source.sin_addr.s_addr)),
        u16::from_be(source.sin_port),
    );
    Ok((length as usize, source, destination))
}

pub type NetworkSource = Box<dyn FnMut() -> Option<Network> + Send>;

pub struct Responder {
    socket: UdpSocket,
    advert: Advert,
    network: NetworkSource,
    group: SocketAddr,
    port: u16,
    multicast: bool,
    gaps: [Duration; 3],
}

impl Responder {
    pub fn bind(
        listen: SocketAddr,
        advert: Advert,
        network: NetworkSource,
    ) -> Result<Self, String> {
        let socket = bind_shared(listen).map_err(|e| format!("cannot bind mDNS {listen}: {e}"))?;
        socket
            .set_read_timeout(Some(TICK))
            .and_then(|()| socket.set_multicast_ttl_v4(255))
            .map_err(|e| format!("cannot configure mDNS {listen}: {e}"))?;
        Ok(Self {
            socket,
            advert,
            network,
            group: SocketAddr::from((GROUP, PORT)),
            port: PORT,
            multicast: !listen.ip().is_loopback(),
            gaps: ANNOUNCEMENT_GAPS,
        })
    }

    #[cfg(test)]
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    fn join(&self, network: Network, report: bool) {
        if !self.multicast {
            return;
        }
        match self.socket.join_multicast_v4(&GROUP, &network.address) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AddrInUse => {}
            Err(e) if report => {
                eprintln!("mDNS: cannot join {GROUP} on {}: {e}", network.address)
            }
            Err(_) => return,
        }
        let interface = libc::in_addr {
            s_addr: u32::from(network.address).to_be(),
        };
        if let Err(e) = set_option(
            self.socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_MULTICAST_IF,
            &interface,
        ) && report
        {
            eprintln!("mDNS: cannot send multicast from {}: {e}", network.address);
        }
    }

    fn send(&self, packet: &[u8], to: SocketAddr, warned: &mut bool) {
        match self.socket.send_to(packet, to) {
            Ok(_) => *warned = false,
            Err(e) if !*warned => {
                eprintln!("mDNS: cannot send to {to}: {e}");
                *warned = true;
            }
            Err(_) => {}
        }
    }

    fn multicast(
        &self,
        answers: &[Record],
        additionals: &[Record],
        limiter: &mut Limiter,
        warned: &mut bool,
    ) {
        let now = Instant::now();
        self.send(
            &encode(0, &[], answers, additionals, false),
            self.group,
            warned,
        );
        limiter.record(answers, now);
        limiter.record(additionals, now);
    }

    pub fn run(mut self) -> ! {
        let mut current: Option<Network> = None;
        let mut next_check = Instant::now();
        let mut next_announcement: Option<Instant> = None;
        let mut gaps = self.gaps.into_iter();
        let mut limiter = Limiter::default();
        let mut delayed: Option<Delayed> = None;
        let mut warned = false;
        let mut buffer = [0u8; 9000];
        loop {
            let now = Instant::now();
            if now >= next_check {
                next_check = now + TICK;
                let network = (self.network)();
                if network != current {
                    limiter = Limiter::default();
                    delayed = None;
                    match network {
                        Some(n) => {
                            eprintln!(
                                "mDNS: announcing {} at {}",
                                self.advert.instance(),
                                n.address
                            );
                            self.join(n, true);
                            gaps = self.gaps.into_iter();
                            next_announcement = Some(now);
                        }
                        None => {
                            eprintln!("mDNS: no usable IPv4 address, silent until there is one");
                            next_announcement = None;
                        }
                    }
                    current = network;
                } else if let Some(n) = network {
                    self.join(n, false);
                }
            }
            if let Some(network) = current
                && next_announcement.is_some_and(|due| now >= due)
            {
                let records = announcement(&self.advert, network.address);
                self.multicast(&records, &[], &mut limiter, &mut warned);
                next_announcement = gaps.next().map(|gap| now + gap);
            }
            if delayed.as_ref().is_some_and(|d| now >= d.due) {
                let Delayed {
                    answers,
                    additionals,
                    ..
                } = delayed.take().expect("checked above");
                let answers = limiter.admit(answers, now);
                let additionals = dedup(limiter.admit(additionals, now), &answers);
                if !answers.is_empty() {
                    self.multicast(&answers, &additionals, &mut limiter, &mut warned);
                }
            }
            let wait = delayed
                .as_ref()
                .map_or(TICK, |d| d.due.saturating_duration_since(now).min(TICK))
                .max(Duration::from_millis(1));
            let _ = self.socket.set_read_timeout(Some(wait));
            let received = receive_with_destination(&self.socket, &mut buffer);
            let (len, source, destination) = match received {
                Ok(received) => received,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    continue;
                }
                Err(e) => {
                    eprintln!("mDNS: receive failed: {e}");
                    thread::sleep(TICK);
                    continue;
                }
            };
            let Some(network) = current else {
                continue;
            };
            let near = network.contains(*source.ip());
            let legacy = source.port() != self.port;
            if !near && (legacy || destination != Some(GROUP)) {
                continue;
            }
            let Some(query) = parse_query(&buffer[..len], legacy) else {
                continue;
            };
            let (answers, additionals) = select(&self.advert, network.address, &query, legacy);
            if answers.is_empty() {
                continue;
            }
            if legacy || near && query.questions.iter().any(|q| q.unicast) {
                let questions = if legacy { &query.questions[..] } else { &[] };
                let id = if legacy { query.id } else { 0 };
                let reply = encode(id, questions, &answers, &additionals, legacy);
                self.send(&reply, SocketAddr::V4(source), &mut warned);
                continue;
            }
            let now = Instant::now();
            let answers = limiter.admit(answers, now);
            if answers.is_empty() {
                continue;
            }
            let additionals = dedup(limiter.admit(additionals, now), &answers);
            if let Some(waiting) = delayed.as_mut() {
                let merged = answers
                    .into_iter()
                    .chain(waiting.answers.drain(..))
                    .collect();
                waiting.answers = dedup(merged, &[]);
                let merged = additionals
                    .into_iter()
                    .chain(waiting.additionals.drain(..))
                    .collect();
                waiting.additionals = dedup(merged, &waiting.answers);
            } else if answers.iter().all(|record| record.unique) {
                self.multicast(&answers, &additionals, &mut limiter, &mut warned);
            } else {
                delayed = Some(Delayed {
                    due: now + shared_delay(),
                    answers,
                    additionals,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Mac;
    use std::sync::{Arc, Mutex};

    fn advert() -> Advert {
        let identity = Identity::new(None, Mac::parse("02:00:00:ab:cd:ef").unwrap()).unwrap();
        Advert::new(&identity, 6053)
    }

    fn query(id: u16, questions: &[(&str, u16, u16)]) -> Vec<u8> {
        let mut out = Vec::new();
        for value in [id, 0, questions.len() as u16, 0, 0, 0] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        for (name, kind, class) in questions {
            out.extend(name_bytes(name));
            out.extend_from_slice(&kind.to_be_bytes());
            out.extend_from_slice(&class.to_be_bytes());
        }
        out
    }

    #[derive(Debug)]
    struct Parsed {
        id: u16,
        flags: u16,
        questions: usize,
        records: Vec<(String, u16, u16, u32, Vec<u8>)>,
        additional: usize,
    }

    fn parse_response(packet: &[u8]) -> Parsed {
        let questions = read_u16(packet, 4).unwrap() as usize;
        let answers = read_u16(packet, 6).unwrap() as usize;
        let additional = read_u16(packet, 10).unwrap() as usize;
        let mut at = 12;
        for _ in 0..questions {
            at = read_name(packet, at).unwrap().1 + 4;
        }
        let mut records = Vec::new();
        for _ in 0..answers + additional {
            let (name, next) = read_name(packet, at).unwrap();
            let kind = read_u16(packet, next).unwrap();
            let class = read_u16(packet, next + 2).unwrap();
            let ttl = u32::from_be_bytes(packet[next + 4..next + 8].try_into().unwrap());
            let len = read_u16(packet, next + 8).unwrap() as usize;
            let data = packet[next + 10..next + 10 + len].to_vec();
            at = next + 10 + len;
            records.push((name, kind, class, ttl, data));
        }
        assert_eq!(at, packet.len());
        Parsed {
            id: read_u16(packet, 0).unwrap(),
            flags: read_u16(packet, 2).unwrap(),
            questions,
            records,
            additional,
        }
    }

    fn txt(data: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let len = data[at] as usize;
            out.push(String::from_utf8(data[at + 1..at + 1 + len].to_vec()).unwrap());
            at += 1 + len;
        }
        out
    }

    const ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 10);

    #[test]
    fn browse_answers_with_every_record() {
        let packet = query(7, &[(SERVICE, TYPE_PTR, CLASS_IN)]);
        let reply = answer(
            &advert(),
            ADDRESS,
            &parse_query(&packet, false).unwrap(),
            false,
        )
        .unwrap();
        let parsed = parse_response(&reply);
        assert_eq!((parsed.id, parsed.flags, parsed.questions), (0, 0x8400, 0));
        assert_eq!(parsed.additional, 3);
        let kinds: Vec<_> = parsed.records.iter().map(|r| r.1).collect();
        assert_eq!(kinds, [TYPE_PTR, TYPE_SRV, TYPE_TXT, TYPE_A]);
        let instance = "opendot-abcdef._esphomelib._tcp.local";
        assert_eq!(parsed.records[0].4, name_bytes(instance));
        assert_eq!(parsed.records[0].2, CLASS_IN);
        let srv = &parsed.records[1];
        assert_eq!(srv.0, instance);
        assert_eq!(srv.2, CLASS_IN | CACHE_FLUSH);
        assert_eq!(&srv.4[4..6], &6053u16.to_be_bytes());
        assert_eq!(&srv.4[6..], &name_bytes("opendot-abcdef.local")[..]);
        let entries = txt(&parsed.records[2].4);
        assert!(entries.contains(&"mac=020000abcdef".to_string()));
        assert!(entries.contains(&format!("api_encryption={NOISE}")));
        assert!(entries.contains(&"friendly_name=opendot-abcdef".to_string()));
        assert_eq!(parsed.records[3].0, "opendot-abcdef.local");
        assert_eq!(parsed.records[3].4, ADDRESS.octets());
        assert_eq!(parsed.records[3].3, HOST_TTL);
    }

    #[test]
    fn specific_questions() {
        let advert = advert();
        let ask = |name: &str, kind| {
            let packet = query(1, &[(name, kind, CLASS_IN)]);
            answer(
                &advert,
                ADDRESS,
                &parse_query(&packet, false).unwrap(),
                false,
            )
            .map(|r| {
                parse_response(&r)
                    .records
                    .iter()
                    .map(|r| r.1)
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(ask("OpenDot-ABCDEF.local", TYPE_A), Some(vec![TYPE_A]));
        assert_eq!(ask("opendot-abcdef.local", TYPE_ANY), Some(vec![TYPE_A]));
        assert_eq!(ask("opendot-abcdef.local", 28), Some(vec![47]));
        assert_eq!(
            ask("opendot-abcdef._esphomelib._tcp.local", TYPE_ANY),
            Some(vec![TYPE_SRV, TYPE_TXT, TYPE_A])
        );
        assert_eq!(
            ask("opendot-abcdef._esphomelib._tcp.local", TYPE_TXT),
            Some(vec![TYPE_TXT])
        );
        assert_eq!(ask("opendot-abcdef._esphomelib._tcp.local", 28), None);
        assert_eq!(ask(SERVICES, TYPE_PTR), Some(vec![TYPE_PTR]));
        assert_eq!(ask("_http._tcp.local", TYPE_PTR), None);
        assert_eq!(ask("other.local", TYPE_A), None);
        assert_eq!(ask("other.local", 28), None);
    }

    const HOST: &str = "opendot-abcdef.local";
    const A_EXISTS: &[u8] =
        b"\x0eopendot-abcdef\x05local\0\0\x01\x80\x01\0\0\0\x78\0\x04\xc0\0\x02\x0a";
    const ONLY_A_EXISTS: &[u8] = b"\x0eopendot-abcdef\x05local\0\0\x2f\x80\x01\0\0\0\x78\0\x19\
        \x0eopendot-abcdef\x05local\0\0\x01\x40";

    fn answer_bytes(packet: &[u8], legacy: bool) -> Option<Vec<u8>> {
        answer(
            &advert(),
            ADDRESS,
            &parse_query(packet, legacy).unwrap(),
            legacy,
        )
    }

    #[test]
    fn a_record_the_host_does_not_have_is_denied() {
        let denial = [b"\0\0\x84\0\0\0\0\x01\0\0\0\0", ONLY_A_EXISTS].concat();
        for kind in [28, TYPE_TXT, 47, 65, 257] {
            for class in [CLASS_IN, 0x8001] {
                let packet = query(0, &[(HOST, kind, class)]);
                assert_eq!(answer_bytes(&packet, false).unwrap(), denial, "{kind}");
            }
        }
    }

    #[test]
    fn a_question_for_both_addresses_gets_one_and_the_denial_of_the_other() {
        let packet = query(0, &[(HOST, TYPE_A, CLASS_IN), (HOST, 28, CLASS_IN)]);
        let both = [b"\0\0\x84\0\0\0\0\x02\0\0\0\0", A_EXISTS, ONLY_A_EXISTS].concat();
        assert_eq!(answer_bytes(&packet, false).unwrap(), both);
        let packet = query(0, &[(HOST, 28, CLASS_IN), (HOST, 65, CLASS_IN)]);
        let once = [b"\0\0\x84\0\0\0\0\x01\0\0\0\0", ONLY_A_EXISTS].concat();
        assert_eq!(answer_bytes(&packet, false).unwrap(), once);
    }

    #[test]
    fn a_denial_the_querier_already_knows_is_sent_again() {
        let mut packet = query(0, &[(HOST, 28, CLASS_IN)]);
        let fresh = answer_bytes(&packet, false);
        packet[7] = 1;
        packet.extend(ONLY_A_EXISTS);
        assert!(fresh.is_some());
        assert_eq!(answer_bytes(&packet, false), fresh);
    }

    #[test]
    fn a_legacy_query_gets_no_denial() {
        let packet = query(7, &[(HOST, 28, CLASS_IN)]);
        assert_eq!(answer_bytes(&packet, true), None);
        let packet = query(7, &[(HOST, TYPE_A, CLASS_IN), (HOST, 28, CLASS_IN)]);
        let parsed = parse_response(&answer_bytes(&packet, true).unwrap());
        assert_eq!((parsed.questions, parsed.records.len()), (2, 1));
        assert_eq!(parsed.records[0].1, TYPE_A);
    }

    #[test]
    fn every_record_of_the_longest_name_fits_one_ethernet_frame() {
        let name = "a".repeat(31);
        let identity =
            Identity::new(Some(name.clone()), Mac::parse("02:00:00:ab:cd:ef").unwrap()).unwrap();
        let packet = query(
            0,
            &[
                (SERVICES, TYPE_ANY, CLASS_IN),
                (SERVICE, TYPE_ANY, CLASS_IN),
                (&format!("{name}.{SERVICE}"), TYPE_ANY, CLASS_IN),
                (&format!("{name}.local"), TYPE_ANY, CLASS_IN),
                (&format!("{name}.local"), 28, CLASS_IN),
            ],
        );
        let reply = answer(
            &Advert::new(&identity, 6053),
            ADDRESS,
            &parse_query(&packet, false).unwrap(),
            false,
        )
        .unwrap();
        assert_eq!(parse_response(&reply).records.len(), 6);
        assert!(reply.len() <= 1500 - 20 - 8, "{}", reply.len());
    }

    #[test]
    fn legacy_unicast_echoes_the_question() {
        let packet = query(0x1234, &[("opendot-abcdef.local", TYPE_A, CLASS_IN)]);
        let reply = answer(
            &advert(),
            ADDRESS,
            &parse_query(&packet, true).unwrap(),
            true,
        )
        .unwrap();
        let parsed = parse_response(&reply);
        assert_eq!((parsed.id, parsed.questions), (0x1234, 1));
        assert_eq!(parsed.records[0].2, CLASS_IN);
        assert_eq!(parsed.records[0].3, LEGACY_TTL);
    }

    #[test]
    fn a_question_for_the_root_is_echoed_with_a_single_zero() {
        assert_eq!(name_bytes(""), [0]);
        let mut packet = query(7, &[("opendot-abcdef.local", TYPE_A, CLASS_IN)]);
        packet[5] = 2;
        packet.extend([0, 0, 2, 0, 1]);
        let reply = answer(
            &advert(),
            ADDRESS,
            &parse_query(&packet, true).unwrap(),
            true,
        )
        .unwrap();
        let parsed = parse_response(&reply);
        assert_eq!((parsed.questions, parsed.records.len()), (2, 1));
        assert_eq!(parsed.records[0].4, ADDRESS.octets());
    }

    #[test]
    fn malformed_queries_are_ignored() {
        let good = query(1, &[(SERVICE, TYPE_PTR, CLASS_IN)]);
        assert!(parse_query(&good, false).is_some());
        let mut response = good.clone();
        response[2] = 0x84;
        assert!(parse_query(&response, false).is_none());
        let mut opcode = good.clone();
        opcode[2] = 0x28;
        assert!(parse_query(&opcode, false).is_none());
        for cut in 0..good.len() {
            assert!(parse_query(&good[..cut], false).is_none(), "{cut}");
        }
        let mut looped = query(1, &[]);
        looped[5] = 1;
        looped.extend([0xc0, 12, 0, 1, 0, 1]);
        assert!(parse_query(&looped, false).is_none());
        let mut too_many = good.clone();
        too_many[5] = 200;
        assert!(parse_query(&too_many, false).is_none());
        let mut dotted = query(1, &[]);
        dotted[5] = 1;
        dotted.extend([3, b'a', b'.', b'b', 0, 0, 1, 0, 1]);
        assert!(parse_query(&dotted, false).is_none());
    }

    const BROWSED: [&str; 47] = [
        "_airplay._tcp",
        "_raop._tcp",
        "_googlecast._tcp",
        "_hap._tcp",
        "_hap._udp",
        "_homekit._tcp",
        "_ipp._tcp",
        "_ipps._tcp",
        "_printer._tcp",
        "_pdl-datastream._tcp",
        "_http._tcp",
        "_https._tcp",
        "_ssh._tcp",
        "_sftp-ssh._tcp",
        "_smb._tcp",
        "_afpovertcp._tcp",
        "_nfs._tcp",
        "_ftp._tcp",
        "_webdav._tcp",
        "_daap._tcp",
        "_dacp._tcp",
        "_touch-able._tcp",
        "_appletv-v2._tcp",
        "_companion-link._tcp",
        "_sleep-proxy._udp",
        "_spotify-connect._tcp",
        "_sonos._tcp",
        "_soundtouch._tcp",
        "_amzn-wplay._tcp",
        "_androidtvremote2._tcp",
        "_bluesound._tcp",
        "_elg._tcp",
        "_hue._tcp",
        "_coap._udp",
        "_matter._tcp",
        "_matterc._udp",
        "_meshcop._udp",
        "_miio._udp",
        "_mqtt._tcp",
        "_nut._tcp",
        "_octoprint._tcp",
        "_plexmediasvr._tcp",
        "_shelly._tcp",
        "_uscan._tcp",
        "_uscans._tcp",
        "_workstation._tcp",
        "_zwave-js-server._tcp",
    ];

    fn browse(services: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for value in [0, 0, services.len() as u16, 0, 0, 0] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        let mut suffixes: Vec<(&str, usize)> = Vec::new();
        for service in services {
            let (label, protocol) = service.split_once('.').unwrap();
            out.push(label.len() as u8);
            out.extend_from_slice(label.as_bytes());
            match suffixes.iter().find(|(known, _)| *known == protocol) {
                Some((_, at)) => out.extend((0xc000 | *at as u16).to_be_bytes()),
                None => {
                    suffixes.push((protocol, out.len()));
                    out.extend(name_bytes(&format!("{protocol}.local")));
                }
            }
            out.extend_from_slice(&TYPE_PTR.to_be_bytes());
            out.extend_from_slice(&CLASS_IN.to_be_bytes());
        }
        out
    }

    #[test]
    fn a_search_for_many_service_types_at_once_is_answered() {
        let mut services = BROWSED.to_vec();
        services.insert(45, "_esphomelib._tcp");
        assert_eq!(services.len(), 48);
        let query = parse_query(&browse(&services), false).unwrap();
        assert_eq!(query.questions[45].name, SERVICE);
        let reply = answer(&advert(), ADDRESS, &query, false).unwrap();
        let parsed = parse_response(&reply);
        assert_eq!((parsed.records.len(), parsed.additional), (4, 3));
    }

    #[test]
    fn the_question_limit_is_lower_for_a_legacy_query() {
        let ask = |count, legacy| {
            let packet = browse(&vec!["_esphomelib._tcp"; count]);
            parse_query(&packet, legacy).map(|query| query.questions.len())
        };
        assert_eq!(ask(256, false), Some(256));
        assert_eq!(ask(257, false), None);
        assert_eq!(ask(32, true), Some(32));
        assert_eq!(ask(33, true), None);
    }

    #[test]
    fn compressed_question_names() {
        let mut packet = query(1, &[(SERVICE, TYPE_PTR, CLASS_IN)]);
        packet[5] = 2;
        packet.extend([0xc0, 12, 0, TYPE_SRV as u8, 0x80, 1]);
        let parsed = parse_query(&packet, false).unwrap();
        assert_eq!(parsed.questions[1].name, SERVICE);
        assert!(parsed.questions[1].unicast);
        assert!(!parsed.questions[0].unicast);
    }

    #[test]
    fn subnet_check() {
        let network = Network {
            address: ADDRESS,
            netmask: Ipv4Addr::new(255, 255, 255, 0),
        };
        assert!(network.contains(Ipv4Addr::new(192, 0, 2, 200)));
        assert!(!network.contains(Ipv4Addr::new(198, 51, 100, 1)));
    }

    fn receive(socket: &UdpSocket) -> Option<Parsed> {
        let mut buffer = [0u8; 2048];
        match socket.recv_from(&mut buffer) {
            Ok((len, _)) => Some(parse_response(&buffer[..len])),
            Err(_) => None,
        }
    }

    #[test]
    fn late_announcements_outlive_the_cached_address() {
        let [first, second, third] = ANNOUNCEMENT_GAPS;
        assert!(second > Duration::from_secs(u64::from(HOST_TTL) + 30));
        assert!(second >= first * 2 && third >= second * 2);

        let mut responder = Responder::bind(
            "127.0.0.1:0".parse().unwrap(),
            advert(),
            Box::new(|| {
                Some(Network {
                    address: Ipv4Addr::LOCALHOST,
                    netmask: Ipv4Addr::new(255, 0, 0, 0),
                })
            }),
        )
        .unwrap();
        responder.gaps = [Duration::from_millis(50); 3];
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        responder.group = listener.local_addr().unwrap();
        thread::spawn(move || responder.run());
        for _ in 0..4 {
            let announced = receive(&listener).unwrap();
            assert_eq!(announced.records[4].4, [127, 0, 0, 1]);
        }
        assert!(receive(&listener).is_none());
    }

    #[test]
    fn announces_again_after_loss_and_renumbering() {
        let loopback = Network {
            address: Ipv4Addr::LOCALHOST,
            netmask: Ipv4Addr::new(255, 0, 0, 0),
        };
        let state = Arc::new(Mutex::new(Some(loopback)));
        let source = Arc::clone(&state);
        let mut responder = Responder::bind(
            "127.0.0.1:0".parse().unwrap(),
            advert(),
            Box::new(move || *source.lock().unwrap()),
        )
        .unwrap();
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        responder.group = listener.local_addr().unwrap();
        let responder_addr = responder.local_addr().unwrap();
        thread::spawn(move || responder.run());

        let deadline = Instant::now() + Duration::from_secs(4);
        let mut announcements = 0;
        while Instant::now() < deadline && announcements < 2 {
            if let Some(parsed) = receive(&listener) {
                assert_eq!(parsed.records.len(), 5);
                assert_eq!(parsed.records[4].4, [127, 0, 0, 1]);
                announcements += 1;
            }
        }
        assert_eq!(announcements, 2);

        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let ask = query(9, &[("opendot-abcdef.local", TYPE_A, CLASS_IN)]);
        client.send_to(&ask, responder_addr).unwrap();
        let reply = receive(&client).unwrap();
        assert_eq!(
            (reply.id, reply.records[0].4.as_slice()),
            (9, &[127, 0, 0, 1][..])
        );

        *state.lock().unwrap() = None;
        thread::sleep(Duration::from_millis(2500));
        while receive(&listener).is_some() {}
        client.send_to(&ask, responder_addr).unwrap();
        assert!(receive(&client).is_none());

        *state.lock().unwrap() = Some(loopback);
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut announcements = 0;
        while Instant::now() < deadline && announcements < 2 {
            if receive(&listener).is_some() {
                announcements += 1;
            }
        }
        assert_eq!(announcements, 2);
        client.send_to(&ask, responder_addr).unwrap();
        assert!(receive(&client).is_some());

        let renumbered = Network {
            address: Ipv4Addr::new(127, 0, 0, 2),
            netmask: Ipv4Addr::new(255, 0, 0, 0),
        };
        *state.lock().unwrap() = Some(renumbered);
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut announced = Vec::new();
        while Instant::now() < deadline && announced.len() < 2 {
            if let Some(parsed) = receive(&listener) {
                announced.push(parsed.records[4].4.clone());
            }
        }
        assert_eq!(announced, [vec![127, 0, 0, 2], vec![127, 0, 0, 2]]);
        client.send_to(&ask, responder_addr).unwrap();
        assert_eq!(receive(&client).unwrap().records[0].4, [127, 0, 0, 2]);
    }

    #[test]
    fn queries_from_other_networks_are_ignored() {
        let network = Network {
            address: Ipv4Addr::LOCALHOST,
            netmask: Ipv4Addr::new(255, 255, 255, 255),
        };
        let responder = Responder::bind(
            "127.0.0.1:0".parse().unwrap(),
            advert(),
            Box::new(move || Some(network)),
        )
        .unwrap();
        let responder_addr = responder.local_addr().unwrap();
        thread::spawn(move || responder.run());
        thread::sleep(Duration::from_millis(200));
        let client = UdpSocket::bind("127.0.0.2:0").or_else(|_| UdpSocket::bind("127.0.0.1:0"));
        let client = client.unwrap();
        if client.local_addr().unwrap().ip() != Ipv4Addr::new(127, 0, 0, 2) {
            return;
        }
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let ask = query(9, &[("opendot-abcdef.local", TYPE_A, CLASS_IN)]);
        client.send_to(&ask, responder_addr).unwrap();
        assert!(receive(&client).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_question_from_another_network_is_answered_only_to_the_group() {
        let network = Network {
            address: Ipv4Addr::LOCALHOST,
            netmask: Ipv4Addr::new(255, 255, 255, 255),
        };
        let mut responder = Responder::bind(
            "0.0.0.0:0".parse().unwrap(),
            advert(),
            Box::new(move || Some(network)),
        )
        .unwrap();
        let port = responder.local_addr().unwrap().port();
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        let neighbour = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mdns = neighbour.local_addr().unwrap().port();
        let far = UdpSocket::bind(("127.0.0.2", mdns)).unwrap();
        let far_legacy = UdpSocket::bind("127.0.0.2:0").unwrap();
        for socket in [&neighbour, &far, &far_legacy] {
            let interface = libc::in_addr {
                s_addr: u32::from(Ipv4Addr::LOCALHOST).to_be(),
            };
            set_option(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_MULTICAST_IF,
                &interface,
            )
            .unwrap();
        }
        let wait = |socket: &UdpSocket, millis| {
            socket
                .set_read_timeout(Some(Duration::from_millis(millis)))
                .unwrap();
            receive(socket)
        };
        responder.group = listener.local_addr().unwrap();
        responder.port = mdns;
        responder.gaps = [Duration::from_secs(60); 3];
        thread::spawn(move || responder.run());
        assert_eq!(wait(&listener, 5000).unwrap().records.len(), 5);

        let direct = (Ipv4Addr::LOCALHOST, port);
        let group = (GROUP, port);
        let every_host = (Ipv4Addr::new(224, 0, 0, 1), port);
        let multicast = query(5, &[(HOST, 28, CLASS_IN)]);
        let unicast = query(5, &[(HOST, 28, 0x8001)]);
        let address = query(5, &[(HOST, TYPE_A, CLASS_IN)]);
        for question in [&multicast, &unicast] {
            far.send_to(question, direct).unwrap();
            far.send_to(question, every_host).unwrap();
        }
        for target in [direct, group, every_host] {
            far_legacy.send_to(&address, target).unwrap();
        }
        neighbour.send_to(&unicast, group).unwrap();
        let reply = wait(&neighbour, 5000).unwrap();
        assert_eq!((reply.id, reply.records[0].1), (0, TYPE_NSEC));
        for socket in [&listener, &neighbour, &far, &far_legacy] {
            assert!(wait(socket, 50).is_none(), "{:?}", socket.local_addr());
        }

        let started = Instant::now();
        for _ in 0..50 {
            far.send_to(&unicast, group).unwrap();
            far.send_to(&multicast, group).unwrap();
        }
        let reply = wait(&listener, 5000).unwrap();
        assert_eq!((reply.id, reply.records.len()), (0, 1));
        assert_eq!(reply.records[0].1, TYPE_NSEC);
        neighbour.send_to(&unicast, direct).unwrap();
        assert!(wait(&neighbour, 5000).is_some());
        let mut more = 0;
        while wait(&listener, 50).is_some() {
            more += 1;
        }
        assert!(more <= started.elapsed().as_secs(), "{more} more answers");
        for socket in [&neighbour, &far] {
            assert!(wait(socket, 50).is_none(), "{:?}", socket.local_addr());
        }

        thread::sleep(RATE_LIMIT.saturating_sub(started.elapsed()));
        let browse = query(5, &[(SERVICE, TYPE_PTR, 0x8001)]);
        far.send_to(&browse, group).unwrap();
        let reply = wait(&listener, 5000).unwrap();
        assert_eq!((reply.records.len(), reply.additional), (4, 3));
        assert_eq!(reply.records[0].1, TYPE_PTR);
        assert!(wait(&far, 50).is_none());
    }

    #[test]
    fn only_a_query_from_port_5353_may_ask_more_than_32_questions() {
        let loopback = Network {
            address: Ipv4Addr::LOCALHOST,
            netmask: Ipv4Addr::new(255, 0, 0, 0),
        };
        let mut responder = Responder::bind(
            "127.0.0.1:0".parse().unwrap(),
            advert(),
            Box::new(move || Some(loopback)),
        )
        .unwrap();
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let legacy = UdpSocket::bind("127.0.0.1:0").unwrap();
        for socket in [&peer, &legacy] {
            socket
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
        }
        responder.group = listener.local_addr().unwrap();
        responder.port = peer.local_addr().unwrap().port();
        let responder_addr = responder.local_addr().unwrap();
        thread::spawn(move || responder.run());
        thread::sleep(Duration::from_millis(200));

        let ask = |socket: &UdpSocket, count: usize| {
            let mut packet = browse(&vec!["_esphomelib._tcp"; count]);
            let unicast = packet.len() - 2;
            packet[unicast] |= 0x80;
            socket.send_to(&packet, responder_addr).unwrap();
            receive(socket).map(|reply| reply.questions)
        };
        assert_eq!(ask(&peer, 48), Some(0));
        assert_eq!(ask(&legacy, 32), Some(32));
        assert_eq!(ask(&legacy, 33), None);
    }

    fn announced() -> (SocketAddr, UdpSocket, UdpSocket) {
        let loopback = Network {
            address: Ipv4Addr::LOCALHOST,
            netmask: Ipv4Addr::new(255, 0, 0, 0),
        };
        let mut responder = Responder::bind(
            "127.0.0.1:0".parse().unwrap(),
            advert(),
            Box::new(move || Some(loopback)),
        )
        .unwrap();
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        for socket in [&listener, &peer] {
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
        }
        responder.group = listener.local_addr().unwrap();
        responder.port = peer.local_addr().unwrap().port();
        responder.gaps = [Duration::from_secs(60); 3];
        let responder_addr = responder.local_addr().unwrap();
        thread::spawn(move || responder.run());
        assert_eq!(receive(&listener).unwrap().records.len(), 5);
        (responder_addr, listener, peer)
    }

    #[test]
    fn a_denial_goes_out_at_once_and_never_to_a_legacy_port() {
        let multicast = query(0, &[(HOST, 28, CLASS_IN)]);
        let unicast = query(0, &[(HOST, 28, 0x8001)]);
        let (responder, listener, peer) = announced();
        let legacy = UdpSocket::bind("127.0.0.1:0").unwrap();
        for socket in [&listener, &legacy] {
            socket
                .set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
        }
        legacy.send_to(&multicast, responder).unwrap();
        assert!(receive(&legacy).is_none());
        peer.send_to(&unicast, responder).unwrap();
        assert_eq!(receive(&peer).unwrap().records[0].1, 47);
        peer.send_to(&multicast, responder).unwrap();
        peer.send_to(&multicast, responder).unwrap();
        let denial = receive(&listener).unwrap();
        assert_eq!((denial.records.len(), denial.records[0].1), (1, 47));
        assert!(receive(&listener).is_none(), "repeated within a second");

        let at_once = (0..20).any(|_| {
            let (responder, listener, peer) = announced();
            let sent = Instant::now();
            peer.send_to(&multicast, responder).unwrap();
            assert_eq!(receive(&listener).unwrap().records[0].1, 47);
            sent.elapsed() < Duration::from_millis(SHARED_DELAY_MS)
        });
        assert!(at_once, "the denial waited like a shared record");
    }

    #[test]
    fn limiter_holds_each_record_for_a_second() {
        let advert = advert();
        let start = Instant::now();
        let mut limiter = Limiter::default();
        limiter.record(&[advert.ptr(), advert.a(ADDRESS)], start);
        let later = start + Duration::from_millis(999);
        assert!(!limiter.allowed(&advert.ptr(), later));
        assert!(limiter.allowed(&advert.srv(), later));
        assert!(limiter.allowed(&advert.a(Ipv4Addr::new(192, 0, 2, 20)), later));
        assert!(limiter.allowed(&advert.ptr(), start + RATE_LIMIT));
        for _ in 0..200 {
            let delay = shared_delay();
            assert!((20..=120).contains(&delay.as_millis()), "{delay:?}");
        }
    }

    #[test]
    fn multicast_answers_are_delayed_limited_and_aggregated() {
        let loopback = Network {
            address: Ipv4Addr::LOCALHOST,
            netmask: Ipv4Addr::new(255, 0, 0, 0),
        };
        let state = Arc::new(Mutex::new(Some(loopback)));
        let source = Arc::clone(&state);
        let mut responder = Responder::bind(
            "127.0.0.1:0".parse().unwrap(),
            advert(),
            Box::new(move || *source.lock().unwrap()),
        )
        .unwrap();
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        responder.group = listener.local_addr().unwrap();
        responder.port = client.local_addr().unwrap().port();
        let responder_addr = responder.local_addr().unwrap();
        thread::spawn(move || responder.run());

        let mut announcements = 0;
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline && announcements < 2 {
            if receive(&listener).is_some() {
                announcements += 1;
            }
        }
        assert_eq!(announcements, 2);
        thread::sleep(Duration::from_millis(1100));

        let browse = query(1, &[(SERVICE, TYPE_PTR, CLASS_IN)]);
        let sent = Instant::now();
        client.send_to(&browse, responder_addr).unwrap();
        let reply = receive(&listener).expect("a delayed multicast answer");
        let elapsed = sent.elapsed();
        assert!(elapsed >= Duration::from_millis(20), "{elapsed:?}");
        assert_eq!((reply.id, reply.questions), (0, 0));
        assert_eq!(reply.records.len(), 4);

        client.send_to(&browse, responder_addr).unwrap();
        let host = query(2, &[("opendot-abcdef.local", TYPE_A, CLASS_IN)]);
        client.send_to(&host, responder_addr).unwrap();
        assert!(receive(&listener).is_none(), "repeated within a second");

        thread::sleep(Duration::from_millis(1100));
        client.send_to(&browse, responder_addr).unwrap();
        let instance = query(
            3,
            &[("opendot-abcdef._esphomelib._tcp.local", TYPE_SRV, CLASS_IN)],
        );
        client.send_to(&instance, responder_addr).unwrap();
        let reply = receive(&listener).expect("one aggregated answer");
        let kinds: Vec<_> = reply.records[..reply.records.len() - reply.additional]
            .iter()
            .map(|r| r.1)
            .collect();
        assert!(
            kinds.contains(&TYPE_PTR) && kinds.contains(&TYPE_SRV),
            "{kinds:?}"
        );
        assert!(receive(&listener).is_none(), "a single packet");

        thread::sleep(Duration::from_millis(1100));
        let sent = Instant::now();
        client.send_to(&host, responder_addr).unwrap();
        assert!(receive(&listener).is_some());
        assert!(sent.elapsed() < Duration::from_millis(200));

        let renumbered = Network {
            address: Ipv4Addr::new(127, 0, 0, 2),
            netmask: Ipv4Addr::new(255, 0, 0, 0),
        };
        *state.lock().unwrap() = Some(renumbered);
        let deadline = Instant::now() + Duration::from_millis(1500);
        let mut first = None;
        while Instant::now() < deadline && first.is_none() {
            first = receive(&listener);
        }
        let first = first.expect("an announcement right after the address changed");
        assert_eq!(first.records.len(), 5);
        assert_eq!(first.records[4].4, [127, 0, 0, 2]);
        client.send_to(&host, responder_addr).unwrap();
        let mut answered = None;
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline && answered.is_none() {
            answered = receive(&listener).filter(|r| r.records.len() == 1);
        }
        assert!(answered.is_none(), "the new A record was just announced");
    }

    #[test]
    fn loopback_interface_is_found() {
        let found = ["lo", "lo0"].into_iter().find_map(interface_network);
        assert_eq!(found.map(|n| n.address), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(interface_network("opendot-none"), None);
    }
}
