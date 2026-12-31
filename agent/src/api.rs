use crate::diagnostics::{self, Diagnostics};
#[cfg(feature = "media-output")]
use crate::output::{self, Output};
use crate::{
    ambient::{self, Ambient},
    noise::{NoiseKey, Session, Step},
    presence::{self, Presence},
    proto::{Frame, MAX_PAYLOAD, Message, encode_frame, parse_frame},
    sensors::{self, Sensors},
    telemetry::{self, Telemetry},
    voice::{self, Outlet, Voice, Wait},
};
#[cfg(feature = "announce-https")]
use crate::{
    output::Activity,
    session_time::{self, Clock},
    way::{self, Way},
};
use std::{
    collections::VecDeque,
    fmt, fs,
    io::{self, ErrorKind, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::{fd::AsRawFd, unix::net::UnixStream},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(feature = "media-output")]
pub const OUTPUT_NEEDS_KEY: &str = "refusing --output without --encryption-key-file";
pub const DEFAULT_LISTEN: &str = "127.0.0.1:6053";
pub const DEFAULT_INTERFACE: &str = "wlan0";

pub const API_VERSION_MAJOR: u64 = 1;
pub const API_VERSION_MINOR: u64 = 12;
const MANUFACTURER: &str = "OpenDot";
const MODEL: &str = "Echo Dot (5th Gen)";
pub const PROJECT_NAME: &str = "opendot.agent";
const MAX_CLIENTS: usize = 4;
const MAX_WAITING_BYTES: usize = 4096;
#[cfg(feature = "announce-https")]
const WAY_RETRY: Duration = Duration::from_millis(250);
#[cfg(feature = "announce-https")]
const HANG_UP_WAIT: Duration = Duration::from_millis(500);

pub const HELLO_REQUEST: u32 = 1;
pub const HELLO_RESPONSE: u32 = 2;
pub const DISCONNECT_REQUEST: u32 = 5;
pub const DISCONNECT_RESPONSE: u32 = 6;
pub const PING_REQUEST: u32 = 7;
pub const PING_RESPONSE: u32 = 8;
const DEVICE_INFO_REQUEST: u32 = 9;
const DEVICE_INFO_RESPONSE: u32 = 10;
const LIST_ENTITIES_REQUEST: u32 = 11;
const LIST_ENTITIES_SENSOR_RESPONSE: u32 = 16;
const LIST_ENTITIES_DONE_RESPONSE: u32 = 19;
const SUBSCRIBE_STATES_REQUEST: u32 = 20;
const SENSOR_STATE_RESPONSE: u32 = 25;

pub(crate) const STATE_CLASS_MEASUREMENT: u64 = 1;
const STATE_CLASS_TOTAL_INCREASING: u64 = 2;
pub(crate) const ENTITY_CATEGORY_DIAGNOSTIC: u64 = 2;
const UPTIME_OBJECT_ID: &str = "uptime";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mac([u8; 6]);

impl Mac {
    pub fn parse(text: &str) -> Option<Self> {
        let mut bytes = [0u8; 6];
        let mut parts = text.trim().split(':');
        for byte in &mut bytes {
            let part = parts.next()?;
            if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            *byte = u8::from_str_radix(part, 16).ok()?;
        }
        if parts.next().is_some() || bytes == [0; 6] || bytes == [0xff; 6] {
            return None;
        }
        Some(Self(bytes))
    }

    pub fn from_interface(interface: &str) -> Result<Self, String> {
        if interface.is_empty() || interface.contains(['/', '\0']) || interface.starts_with('.') {
            return Err(format!("invalid interface name {interface:?}"));
        }
        let path = format!("/sys/class/net/{interface}/address");
        let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
        Self::parse(&text).ok_or_else(|| format!("{path} holds no usable address"))
    }

    fn suffix(&self) -> String {
        self.0[3..].iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn compact(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{g:02X}")
    }
}

#[derive(Debug, Clone)]
pub struct Identity {
    pub name: String,
    pub mac: Mac,
}

impl Identity {
    pub fn new(name: Option<String>, mac: Mac) -> Result<Self, String> {
        let name = name.unwrap_or_else(|| format!("opendot-{}", mac.suffix()));
        if !valid_name(&name) {
            return Err(format!(
                "invalid name {name:?}: use 1-31 lowercase letters, digits or inner hyphens"
            ));
        }
        Ok(Self { name, mac })
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    (1..=31).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

pub type UptimeSource = Arc<dyn Fn() -> Option<u64> + Send + Sync>;

#[derive(Clone)]
pub struct Config {
    pub identity: Identity,
    pub uptime: UptimeSource,
    pub state_interval: Duration,
    pub keepalive: Duration,
    pub idle_timeout: Duration,
    pub hello_timeout: Duration,
    pub handshake_timeout: Duration,
    pub write_timeout: Duration,
    #[cfg(all(test, feature = "announce-https"))]
    maintenance: Option<std::sync::mpsc::SyncSender<Arc<Clock>>>,
    #[cfg(feature = "weekly-lab")]
    pub weekly: Option<Arc<crate::weekly::Worker>>,
    pub encryption: Option<Arc<NoiseKey>>,
    pub voice: Option<Arc<Voice>>,
    pub sensors: Option<Arc<Sensors>>,
    pub ambient: Option<Arc<Ambient>>,
    pub telemetry: Option<Arc<Telemetry>>,
    pub presence: Option<Arc<Presence>>,
    #[cfg(feature = "media-output")]
    pub output: Option<Arc<Output>>,
    #[cfg(feature = "media-output")]
    pub player: Option<Arc<dyn output::Playback>>,
    pub diagnostics: Option<Arc<Diagnostics>>,
}

impl Config {
    pub fn new(identity: Identity, uptime: UptimeSource) -> Self {
        Self {
            identity,
            uptime,
            state_interval: Duration::from_secs(60),
            keepalive: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(90),
            hello_timeout: Duration::from_secs(10),
            handshake_timeout: Duration::from_secs(5),
            write_timeout: Duration::from_secs(10),
            #[cfg(all(test, feature = "announce-https"))]
            maintenance: None,
            #[cfg(feature = "weekly-lab")]
            weekly: None,
            encryption: None,
            voice: None,
            sensors: None,
            ambient: None,
            telemetry: None,
            presence: None,
            #[cfg(feature = "media-output")]
            output: None,
            #[cfg(feature = "media-output")]
            player: None,
            diagnostics: None,
        }
    }

    pub fn enable_voice(&mut self, voice: Arc<Voice>) -> Result<(), String> {
        if self.voice.is_some() {
            return Err("voice is already configured".into());
        }
        if self.diagnostics.is_none() {
            let diagnostics = Arc::new(Diagnostics::notice_only());
            let publisher = Arc::clone(&diagnostics);
            if !voice.observe(move |notice| publisher.publish_notice(notice)) {
                return Err("the voice satellite already has an observer".into());
            }
            self.diagnostics = Some(diagnostics);
        }
        self.voice = Some(voice);
        Ok(())
    }
}

pub struct Server {
    listener: TcpListener,
    config: Arc<Config>,
    clients: Arc<AtomicUsize>,
}

impl Server {
    pub fn bind(listen: SocketAddr, config: Config) -> Result<Self, String> {
        check_listen(listen, config.encryption.is_some())?;
        if config.voice.is_some() && config.encryption.is_none() {
            return Err("refusing --voice without --encryption-key-file".into());
        }
        #[cfg(feature = "media-output")]
        if config.output.is_some() && config.encryption.is_none() {
            return Err(OUTPUT_NEEDS_KEY.into());
        }
        let listener =
            TcpListener::bind(listen).map_err(|e| format!("cannot bind {listen}: {e}"))?;
        Ok(Self {
            listener,
            config: Arc::new(config),
            clients: Arc::new(AtomicUsize::new(0)),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn run(self) -> ! {
        loop {
            let (stream, peer) = match self.listener.accept() {
                Ok(accepted) => accepted,
                Err(e) => {
                    eprintln!("accept failed: {e}");
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            if self
                .config
                .voice
                .as_ref()
                .is_some_and(|v| v.closing().is_some())
            {
                continue;
            }
            let accepted = Instant::now();
            let Some(slot) = ClientSlot::acquire(&self.clients) else {
                eprintln!("{peer}: rejected, {MAX_CLIENTS} clients already connected");
                continue;
            };
            let config = Arc::clone(&self.config);
            let spawned = thread::Builder::new()
                .name(format!("api {peer}"))
                .spawn(move || {
                    eprintln!("{peer}: connected");
                    let result = Connection::new(stream, &config, accepted).run();
                    drop(slot);
                    match result {
                        Ok(reason) => eprintln!("{peer}: closed ({reason})"),
                        Err(e) => eprintln!("{peer}: closed ({e})"),
                    }
                });
            if let Err(e) = spawned {
                eprintln!("{peer}: rejected, cannot start a thread: {e}");
            }
        }
    }
}

fn check_listen(listen: SocketAddr, encrypted: bool) -> Result<(), String> {
    if encrypted || listen.ip().is_loopback() {
        return Ok(());
    }
    Err(format!(
        "refusing {listen}: without --encryption-key-file the API is plaintext and listens on loopback only"
    ))
}

struct ClientSlot(Arc<AtomicUsize>);

impl ClientSlot {
    fn acquire(clients: &Arc<AtomicUsize>) -> Option<Self> {
        let previous = clients.fetch_add(1, Ordering::SeqCst);
        let slot = Self(Arc::clone(clients));
        (previous < MAX_CLIENTS).then_some(slot)
    }
}

impl Drop for ClientSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(feature = "announce-https")]
struct Timekeeper {
    #[cfg(feature = "weekly-lab")]
    weekly: Option<Arc<crate::weekly::Worker>>,
    #[cfg(test)]
    maintenance: Option<std::sync::mpsc::SyncSender<Arc<Clock>>>,
    clock: Arc<Clock>,
    wake: UnixStream,
}

#[cfg(feature = "announce-https")]
impl Drop for Timekeeper {
    fn drop(&mut self) {
        self.clock.close();
    }
}

enum Flow {
    Continue,
    Close(&'static str),
}

#[derive(Default)]
struct Outbox {
    started: Vec<u8>,
    started_stop: bool,
    waiting: VecDeque<(u32, Vec<u8>)>,
    blocked: Option<Instant>,
}

impl Outbox {
    fn is_empty(&self) -> bool {
        self.started.is_empty() && self.waiting.is_empty()
    }

    fn holds_stop(&self) -> bool {
        (self.started_stop && !self.started.is_empty())
            || self.waiting.iter().any(|(k, p)| voice::is_stop(*k, p))
    }

    fn is_full(&self) -> bool {
        self.waiting.iter().map(|(_, p)| p.len() + 4).sum::<usize>() > MAX_WAITING_BYTES
    }
}

struct Connection<'a> {
    voice: Option<voice::Link<'a>>,
    #[cfg(feature = "media-output")]
    output: Option<output::Link<'a>>,
    diagnostics: Option<diagnostics::Link<'a>>,
    stream: TcpStream,
    outbox: Outbox,
    #[cfg(feature = "announce-https")]
    time: Option<Timekeeper>,
    #[cfg(feature = "announce-https")]
    way: Option<way::Link>,
    config: &'a Config,
    noise: Option<Session<'a>>,
    buffer: Vec<u8>,
    greeted: bool,
    next_state: Option<Instant>,
    sensors: Option<sensors::Link<'a>>,
    ambient: Option<ambient::Link<'a>>,
    telemetry: Option<telemetry::Link<'a>>,
    presence: Option<presence::Link<'a>>,
    accepted: Instant,
    last_received: Instant,
    ping_sent: bool,
    pings_owed: u32,
    #[cfg(feature = "announce-https")]
    pings_before_flushed: u32,
}

impl<'a> Connection<'a> {
    fn new(stream: TcpStream, config: &'a Config, accepted: Instant) -> Self {
        Self {
            voice: None,
            #[cfg(feature = "media-output")]
            output: None,
            diagnostics: None,
            stream,
            outbox: Outbox::default(),
            #[cfg(feature = "announce-https")]
            time: None,
            #[cfg(feature = "announce-https")]
            way: None,
            config,
            noise: config
                .encryption
                .as_deref()
                .map(|key| Session::new(key, &config.identity.name, &config.identity.mac)),
            buffer: Vec::new(),
            greeted: false,
            next_state: None,
            sensors: config.sensors.as_deref().map(Sensors::attach),
            ambient: None,
            telemetry: config.telemetry.as_deref().map(Telemetry::attach),
            presence: None,
            accepted,
            last_received: accepted,
            ping_sent: false,
            pings_owed: 0,
            #[cfg(feature = "announce-https")]
            pings_before_flushed: 0,
        }
    }

    fn run(mut self) -> io::Result<&'static str> {
        let result = self.serve();
        if let Some(link) = &self.voice {
            link.voice.leave(
                link.id,
                self.outbox.holds_stop(),
                unacknowledged(&self.stream),
            );
        }
        result
    }

    fn serve(&mut self) -> io::Result<&'static str> {
        self.stream.set_nodelay(true)?;
        self.stream
            .set_write_timeout(Some(self.config.write_timeout))?;
        if let Some(voice) = self.config.voice.as_deref() {
            limit_send_buffer(&self.stream)?;
            self.voice = Some(voice.attach()?);
            #[cfg(feature = "announce-https")]
            if let Some(chooser) = voice.chooser() {
                let streams = self.voice.as_ref().is_some_and(|link| link.streams());
                self.way =
                    Some(chooser.attach(if streams { Way::Connection } else { Way::Https })?);
            }
        }
        #[cfg(feature = "media-output")]
        if let Some(output) = self.config.output.as_deref() {
            self.output = Some(output.attach()?);
        }
        #[cfg(feature = "announce-https")]
        self.keep_time()?;
        if let Some(diagnostics) = self.config.diagnostics.as_deref() {
            self.diagnostics = Some(diagnostics.attach()?);
        }
        if let Some(ambient) = self.config.ambient.as_deref() {
            self.ambient = Some(ambient.attach()?);
        }
        if let Some(presence) = self.config.presence.as_deref() {
            self.presence = Some(presence.attach()?);
        }
        let mut chunk = [0u8; 1024];
        loop {
            while !self.outbox.is_full()
                && let Some(frame) = self.next_frame()?
            {
                if let Flow::Close(reason) = self.handle(frame)? {
                    return Ok(reason);
                }
            }
            let held = self.outbox.is_full();
            let now = Instant::now();
            let unauthenticated = self.noise.as_ref().is_some_and(|s| !s.ready());
            let (deadline, reason) = if self.greeted {
                (self.last_received + self.config.idle_timeout, "timed out")
            } else if unauthenticated {
                let handshake = self.accepted + self.config.handshake_timeout;
                let hello = self.accepted + self.config.hello_timeout;
                if handshake < hello {
                    (handshake, "no handshake in time")
                } else {
                    (hello, "no hello in time")
                }
            } else {
                (
                    self.accepted + self.config.hello_timeout,
                    "no hello in time",
                )
            };
            if now >= deadline {
                return Ok(reason);
            }
            let mut wait = deadline - now;
            if self.greeted && !self.ping_sent {
                let ping_due = self.last_received + self.config.keepalive;
                if now >= ping_due {
                    self.ping()?;
                    self.ping_sent = true;
                    continue;
                }
                wait = wait.min(ping_due - now);
            }
            if let Some(due) = self.next_state {
                if due <= now {
                    self.send_uptime()?;
                    self.next_state = Some(now + self.config.state_interval);
                    continue;
                }
                wait = wait.min(due - now);
            }
            if let Some(due) = self.report_sensors(now)? {
                wait = wait.min(due - now);
            }
            if let Some(due) = self.report_ambient(now)? {
                wait = wait.min(due - now);
            }
            if let Some(due) = self.report_telemetry(now)? {
                wait = wait.min(due - now);
            }
            if let Some(due) = self.report_presence(now)? {
                wait = wait.min(due - now);
            }
            #[cfg(feature = "announce-https")]
            self.ask_time()?;
            let voice = self.voice.as_ref().map(|link| (link.voice, link.id));
            let mut step = match voice {
                Some((voice, id)) => voice.step(id, self)?,
                None => Wait::default(),
            };
            self.flush()?;
            step.writable |= self.report_problem()?;
            step.writable |= self.report_notice()?;
            step.writable |= self.report_output()?;
            step.writable |= self.report_diagnostics()?;
            #[cfg(feature = "announce-https")]
            {
                step.writable |= self.report_way()?;
            }
            self.flush()?;
            #[cfg(feature = "announce-https")]
            match self.change_of_way() {
                Some(true) => {
                    if let Some(time) = &self.time {
                        time.clock.close();
                    }
                    drop(self.voice.take());
                    self.hang_up();
                    return Ok("the way of the answers changes");
                }
                Some(false) => step = step.or(Wait::until(Instant::now() + WAY_RETRY)),
                None => {}
            }
            if let Some((voice, id)) = voice
                && let Some(deadline) = voice.closing()
            {
                if voice.is_done(id) && self.outbox.is_empty() {
                    #[cfg(all(feature = "ul9-button", not(feature = "ul9-improv"), opendot_ul9))]
                    voice.flushed(id);
                    return Ok("the agent stops");
                }
                if Instant::now() >= deadline {
                    return Ok("the agent stops without waiting longer");
                }
                step = step.or(Wait::until(deadline));
            }
            if let Some(blocked) = self.outbox.blocked {
                let deadline = blocked + self.config.write_timeout;
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        ErrorKind::TimedOut,
                        "the client takes no data",
                    ));
                }
                step = step.or(Wait::writable(deadline));
            }
            if held && !self.outbox.is_full() {
                continue;
            }
            if let Some(until) = step.until {
                wait = wait.min(until.saturating_duration_since(Instant::now()));
            }
            if self.wakes().next().is_none() {
                self.stream
                    .set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
            } else if !self.poll(wait, step)? || held {
                continue;
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => return Ok("peer closed"),
                Ok(read) => {
                    self.buffer.extend_from_slice(&chunk[..read]);
                    self.last_received = Instant::now();
                    self.ping_sent = false;
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn wakes(&self) -> impl Iterator<Item = &UnixStream> {
        let voice = self.voice.iter().map(|link| &link.wake);
        #[cfg(feature = "media-output")]
        let voice = voice.chain(self.output.iter().map(|link| &link.wake));
        #[cfg(feature = "announce-https")]
        let voice = voice.chain(self.time.iter().map(|time| &time.wake));
        #[cfg(feature = "announce-https")]
        let voice = voice.chain(self.way.iter().map(|way| &way.wake));
        voice
            .chain(self.diagnostics.iter().map(|link| &link.wake))
            .chain(self.ambient.iter().map(|link| &link.wake))
            .chain(self.presence.iter().map(|link| &link.wake))
    }

    fn report_sensors(&mut self, now: Instant) -> io::Result<Option<Instant>> {
        while let Some((index, value)) = self.sensors.as_mut().and_then(|link| link.pending(now)) {
            if !self.writable()? {
                break;
            }
            self.send(SENSOR_STATE_RESPONSE, &sensors::state(index, value))?;
            if let Some(link) = &mut self.sensors {
                link.reported(index, value);
            }
        }
        Ok(self.sensors.as_mut().and_then(|link| link.next_look(now)))
    }

    fn report_ambient(&mut self, now: Instant) -> io::Result<Option<Instant>> {
        while let Some(pending) = self
            .ambient
            .as_ref()
            .and_then(|link| link.pending(now, fnv1_hash))
        {
            if !self.writable()? {
                break;
            }
            self.send(pending.kind, &pending.payload)?;
            if let Some(link) = &mut self.ambient {
                link.reported(&pending);
            }
        }
        Ok(self.ambient.as_ref().and_then(|link| link.next_look(now)))
    }

    fn report_telemetry(&mut self, now: Instant) -> io::Result<Option<Instant>> {
        while let Some(pending) = self
            .telemetry
            .as_ref()
            .and_then(|link| link.pending(now, fnv1_hash))
        {
            if !self.writable()? {
                break;
            }
            self.send(pending.kind, &pending.payload)?;
            if let Some(link) = &mut self.telemetry {
                link.reported(now, &pending);
            }
        }
        Ok(self.telemetry.as_mut().and_then(|link| link.next_look(now)))
    }

    fn report_presence(&mut self, now: Instant) -> io::Result<Option<Instant>> {
        while let Some(pending) = self
            .presence
            .as_ref()
            .and_then(|link| link.pending(now, fnv1_hash))
        {
            if !self.writable()? {
                break;
            }
            self.send(pending.kind, &pending.payload)?;
            if let Some(link) = &mut self.presence {
                link.reported(&pending);
            }
        }
        Ok(self.presence.as_ref().and_then(|link| link.next_look(now)))
    }

    #[cfg(feature = "announce-https")]
    fn keep_time(&mut self) -> io::Result<()> {
        let needed = self.config.player.is_some();
        #[cfg(feature = "weekly-lab")]
        let needed = needed || self.config.weekly.is_some();
        #[cfg(test)]
        let needed = needed || self.config.maintenance.is_some();
        if self.noise.is_none() || !needed {
            return Ok(());
        }
        let (clock, wake) = Clock::pair(session_time::PATIENCE)?;
        let clock = Arc::new(clock);
        if let Some(link) = &mut self.voice {
            link.clock = Some(Arc::clone(&clock));
        }
        if let Some(link) = &mut self.output {
            link.clock = Some(Arc::clone(&clock));
        }
        self.time = Some(Timekeeper {
            #[cfg(feature = "weekly-lab")]
            weekly: self.config.weekly.clone(),
            clock,
            wake,
            #[cfg(test)]
            maintenance: self.config.maintenance.clone(),
        });
        Ok(())
    }

    #[cfg(feature = "announce-https")]
    fn ask_time(&mut self) -> io::Result<()> {
        if self.time.as_ref().is_some_and(|t| t.clock.take_flush()) {
            self.ping()?;
            self.pings_before_flushed = self.pings_owed;
        }
        if self.time.as_ref().is_some_and(|t| t.clock.take_request()) {
            self.send(session_time::REQUEST, &[])?;
        }
        Ok(())
    }

    fn ping(&mut self) -> io::Result<()> {
        self.send(PING_REQUEST, &[])?;
        self.pings_owed += 1;
        Ok(())
    }

    fn pinged_back(&mut self) {
        self.pings_owed -= 1;
        #[cfg(feature = "announce-https")]
        if self.pings_before_flushed > 0 {
            self.pings_before_flushed -= 1;
            if self.pings_before_flushed == 0
                && let Some(time) = &self.time
            {
                time.clock.flushed();
            }
        }
    }

    #[cfg(not(feature = "media-output"))]
    fn report_problem(&mut self) -> io::Result<bool> {
        Ok(false)
    }

    #[cfg(feature = "media-output")]
    fn report_problem(&mut self) -> io::Result<bool> {
        if self.config.player.is_none() {
            return Ok(false);
        }
        let Some(failed) = self.output.as_ref().and_then(output::Link::pending_problem) else {
            return Ok(false);
        };
        if !self.writable()? {
            return Ok(true);
        }
        let state = output::problem_state(fnv1_hash(output::PROBLEM_OBJECT_ID), failed);
        self.send(output::PROBLEM_STATE_RESPONSE, &state)?;
        if let Some(link) = &mut self.output {
            link.problem_reported(failed);
        }
        Ok(false)
    }

    #[cfg(not(feature = "media-output"))]
    fn report_notice(&mut self) -> io::Result<bool> {
        Ok(false)
    }

    #[cfg(feature = "media-output")]
    fn tells_notice(&self) -> bool {
        self.config.player.is_some() && self.config.voice.is_some()
    }

    #[cfg(feature = "media-output")]
    fn report_notice(&mut self) -> io::Result<bool> {
        if !self.tells_notice() {
            return Ok(false);
        }
        let Some(notice) = self.output.as_ref().and_then(output::Link::pending_notice) else {
            return Ok(false);
        };
        if !self.writable()? {
            return Ok(true);
        }
        let state = output::notice_state(fnv1_hash(output::NOTICE_OBJECT_ID), notice);
        self.send(output::NOTICE_STATE_RESPONSE, &state)?;
        if let Some(link) = &mut self.output {
            link.notice_reported(notice);
        }
        Ok(false)
    }

    #[cfg(not(feature = "media-output"))]
    fn report_output(&mut self) -> io::Result<bool> {
        Ok(false)
    }

    #[cfg(feature = "media-output")]
    fn report_output(&mut self) -> io::Result<bool> {
        let Some((reports, report)) = self.output.as_ref().and_then(output::Link::pending) else {
            return Ok(false);
        };
        if !self.writable()? {
            return Ok(true);
        }
        let state = output::state(fnv1_hash(output::OBJECT_ID), report);
        self.send(output::STATE_RESPONSE, &state)?;
        if let Some(link) = &mut self.output {
            link.reported(reports);
        }
        Ok(false)
    }

    fn report_diagnostics(&mut self) -> io::Result<bool> {
        let Some(link) = &self.diagnostics else {
            return Ok(false);
        };
        let Some((revision, report)) = link.pending() else {
            return Ok(false);
        };
        if !self.writable()? {
            return Ok(true);
        }
        for (kind, state) in link.states(fnv1_hash, report) {
            self.send(kind, &state)?;
        }
        if let Some(link) = &mut self.diagnostics {
            link.reported(revision);
        }
        Ok(false)
    }

    #[cfg(feature = "announce-https")]
    fn report_way(&mut self) -> io::Result<bool> {
        let Some(status) = self.way.as_ref().and_then(way::Link::pending) else {
            return Ok(false);
        };
        if !self.writable()? {
            return Ok(true);
        }
        let state = way::Link::state(fnv1_hash(way::OBJECT_ID), &status);
        self.send(way::STATE_RESPONSE, &state)?;
        if let Some(link) = &mut self.way {
            link.reported(status);
        }
        Ok(false)
    }

    #[cfg(feature = "announce-https")]
    fn change_of_way(&mut self) -> Option<bool> {
        let (way, link) = self.way.as_mut().zip(self.voice.as_ref())?;
        if !link.voice.owns(link.id) {
            return None;
        }
        if let Some(time) = &self.time {
            way.chooser.attend(&time.clock);
        }
        let (outbox, config) = (&self.outbox, self.config);
        let leaving_https = way.serving == Way::Https;
        way.change(Instant::now(), || {
            let silent = config
                .output
                .as_ref()
                .is_none_or(|output| match output.activity() {
                    Activity::Idle => true,
                    Activity::Paused => leaving_https,
                    Activity::Playing => false,
                });
            silent && outbox.is_empty() && link.voice.settled(link.id)
        })
    }

    #[cfg(feature = "announce-https")]
    fn hang_up(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
        if self.stream.set_read_timeout(Some(HANG_UP_WAIT)).is_err() {
            return;
        }
        let deadline = Instant::now() + HANG_UP_WAIT;
        let mut chunk = [0u8; 256];
        while Instant::now() < deadline && matches!(self.stream.read(&mut chunk), Ok(1..)) {}
    }

    fn poll(&self, wait: Duration, step: Wait) -> io::Result<bool> {
        let mut events = 0;
        if !self.outbox.is_full() {
            events |= libc::POLLIN;
        }
        if step.writable {
            events |= libc::POLLOUT;
        }
        let mut fds = vec![poll_fd(self.stream.as_raw_fd(), events)];
        fds.extend(
            self.wakes()
                .map(|wake| poll_fd(wake.as_raw_fd(), libc::POLLIN)),
        );
        poll_all(&mut fds, wait)?;
        for (fd, wake) in fds[1..].iter().zip(self.wakes()) {
            if fd.revents != 0 {
                voice::clear_wake(wake);
            }
        }
        Ok(fds[0].revents & !libc::POLLOUT != 0)
    }

    fn next_frame(&mut self) -> io::Result<Option<Frame>> {
        let Some(session) = &mut self.noise else {
            let Some((frame, used)) = parse_frame(&self.buffer)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("{e:?}")))?
            else {
                return Ok(None);
            };
            self.buffer.drain(..used);
            return Ok(Some(frame));
        };
        loop {
            let step = match session.take_frame(&mut self.buffer, MAX_PAYLOAD) {
                Ok(None) => return Ok(None),
                Ok(Some(frame)) => session.step(&frame),
                Err(rejected) => Err(rejected),
            };
            match step {
                Ok(Step::Reply(bytes)) => self.stream.write_all(&bytes)?,
                Ok(Step::Message(kind, payload)) => return Ok(Some(Frame { kind, payload })),
                Err(rejected) => {
                    if !rejected.reply.is_empty() {
                        let _ = self.stream.write_all(&rejected.reply);
                    }
                    return Err(io::Error::new(ErrorKind::InvalidData, rejected.reason));
                }
            }
        }
    }

    fn handle(&mut self, frame: Frame) -> io::Result<Flow> {
        if !self.greeted && frame.kind != HELLO_REQUEST {
            return Ok(Flow::Close("message before hello"));
        }
        match frame.kind {
            HELLO_REQUEST => {
                self.greeted = true;
                let response = Message::default()
                    .uint(1, API_VERSION_MAJOR)
                    .uint(2, API_VERSION_MINOR)
                    .string(3, &server_info())
                    .string(4, &self.config.identity.name);
                self.send(HELLO_RESPONSE, &response.into_bytes())?;
            }
            DISCONNECT_REQUEST => {
                self.send(DISCONNECT_RESPONSE, &[])?;
                return Ok(Flow::Close("client disconnected"));
            }
            DISCONNECT_RESPONSE => return Ok(Flow::Close("disconnect confirmed")),
            PING_REQUEST => self.send(PING_RESPONSE, &[])?,
            PING_RESPONSE if self.pings_owed > 0 => self.pinged_back(),
            DEVICE_INFO_REQUEST => {
                let features = self.voice.as_ref().map_or(0, |link| link.features());
                let response = device_info(&self.config.identity, features);
                self.send(DEVICE_INFO_RESPONSE, &response)?;
            }
            LIST_ENTITIES_REQUEST => {
                self.send(LIST_ENTITIES_SENSOR_RESPONSE, &uptime_entity())?;
                if self.sensors.is_some() {
                    for entity in sensors::entities() {
                        self.send(LIST_ENTITIES_SENSOR_RESPONSE, &entity)?;
                    }
                }
                if self.ambient.is_some() {
                    for (kind, entity) in ambient::entities(fnv1_hash) {
                        self.send(kind, &entity)?;
                    }
                }
                if self.telemetry.is_some() {
                    for (kind, entity) in telemetry::entities(fnv1_hash) {
                        self.send(kind, &entity)?;
                    }
                }
                if self.presence.is_some() {
                    for (kind, entity) in presence::entities(fnv1_hash) {
                        self.send(kind, &entity)?;
                    }
                }
                #[cfg(feature = "media-output")]
                if self.output.is_some() {
                    let plays = self.config.player.is_some();
                    let entity = output::entity(fnv1_hash(output::OBJECT_ID), plays);
                    self.send(output::LIST_ENTITIES_RESPONSE, &entity)?;
                    if plays {
                        let key = fnv1_hash(output::PROBLEM_OBJECT_ID);
                        self.send(output::LIST_PROBLEM_RESPONSE, &output::problem_entity(key))?;
                    }
                    if self.tells_notice() {
                        let key = fnv1_hash(output::NOTICE_OBJECT_ID);
                        self.send(output::LIST_NOTICE_RESPONSE, &output::notice_entity(key))?;
                    }
                }
                if let Some(link) = &self.diagnostics {
                    for (kind, entity) in link.entities(fnv1_hash) {
                        self.send(kind, &entity)?;
                    }
                }
                #[cfg(feature = "announce-https")]
                if self.way.is_some() {
                    let key = fnv1_hash(way::OBJECT_ID);
                    self.send(way::LIST_RESPONSE, &way::Link::entity(key))?;
                }
                self.send(LIST_ENTITIES_DONE_RESPONSE, &[])?;
            }
            SUBSCRIBE_STATES_REQUEST => {
                #[cfg(feature = "weekly-lab")]
                if let Some(time) = &mut self.time
                    && let Some(worker) = time.weekly.take()
                {
                    worker.subscribe(&time.clock);
                }
                #[cfg(all(test, feature = "announce-https"))]
                if let Some(time) = &mut self.time
                    && let Some(sender) = time.maintenance.take()
                {
                    let _ = sender.try_send(Arc::clone(&time.clock));
                }
                self.next_state = Some(Instant::now());
                if let Some(link) = &mut self.sensors {
                    link.subscribe();
                }
                #[cfg(feature = "media-output")]
                if let Some(link) = &mut self.output {
                    link.subscribe();
                }
                if let Some(link) = &mut self.diagnostics {
                    link.subscribe();
                }
                if let Some(link) = &mut self.ambient {
                    link.subscribe();
                }
                if let Some(link) = &mut self.telemetry {
                    link.subscribe();
                }
                if let Some(link) = &mut self.presence {
                    link.subscribe();
                }
                #[cfg(feature = "announce-https")]
                if let Some(link) = &mut self.way {
                    link.subscribe();
                }
            }
            #[cfg(feature = "media-output")]
            output::COMMAND_REQUEST => {
                #[cfg(feature = "announce-https")]
                if let Some(link) = &self.voice {
                    let key = fnv1_hash(output::OBJECT_ID);
                    if let Some(url) = output::commanded_url(key, &frame.payload) {
                        link.voice.hint(link.id, &url, link.clock.as_ref());
                    }
                }
                if let Some(link) = &mut self.output {
                    let player = self.config.player.as_deref();
                    link.receive(fnv1_hash(output::OBJECT_ID), &frame.payload, player)?;
                }
            }
            #[cfg(feature = "announce-https")]
            session_time::RESPONSE => {
                if let Some(time) = &self.time {
                    time.clock.receive(&frame.payload);
                }
            }
            kind => {
                let reply = match &self.voice {
                    Some(link) => link.receive(kind, &frame.payload)?,
                    None => None,
                };
                if let Some((kind, payload)) = reply {
                    self.send(kind, &payload)?;
                }
            }
        }
        Ok(Flow::Continue)
    }

    fn send_uptime(&mut self) -> io::Result<()> {
        let state = uptime_state((self.config.uptime)());
        self.send(SENSOR_STATE_RESPONSE, &state)
    }

    fn seal(&mut self, kind: u32, payload: &[u8]) -> io::Result<Vec<u8>> {
        match &mut self.noise {
            None => Ok(encode_frame(kind, payload)),
            Some(session) => session.seal(kind, payload),
        }
    }

    fn send(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
        if self.voice.is_none() {
            let bytes = self.seal(kind, payload)?;
            return self.stream.write_all(&bytes);
        }
        self.outbox.waiting.push_back((kind, payload.to_vec()));
        self.flush()
    }

    fn flush(&mut self) -> io::Result<()> {
        loop {
            if self.outbox.started.is_empty() {
                let Some((kind, payload)) = self.outbox.waiting.pop_front() else {
                    self.outbox.blocked = None;
                    return Ok(());
                };
                self.outbox.started_stop = voice::is_stop(kind, &payload);
                self.outbox.started = self.seal(kind, &payload)?;
            }
            match send_now(&self.stream, &self.outbox.started) {
                Ok(sent) => {
                    self.outbox.started.drain(..sent);
                    self.outbox.blocked = None;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    self.outbox.blocked.get_or_insert_with(Instant::now);
                    return Ok(());
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Outlet for Connection<'_> {
    fn writable(&self) -> io::Result<bool> {
        if !self.outbox.is_empty() {
            return Ok(false);
        }
        let mut fds = [poll_fd(self.stream.as_raw_fd(), libc::POLLOUT)];
        poll_all(&mut fds, Duration::ZERO)?;
        Ok(fds[0].revents != 0)
    }

    fn send(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
        Connection::send(self, kind, payload)
    }

    fn send_first(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
        self.outbox.waiting.push_front((kind, payload.to_vec()));
        self.flush()
    }
}

fn send_now(stream: &TcpStream, bytes: &[u8]) -> io::Result<usize> {
    let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
    let sent = unsafe {
        libc::send(
            stream.as_raw_fd(),
            bytes.as_ptr().cast(),
            bytes.len(),
            flags,
        )
    };
    usize::try_from(sent).map_err(|_| io::Error::last_os_error())
}

fn poll_fd(fd: i32, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

pub fn poll_all(fds: &mut [libc::pollfd], wait: Duration) -> io::Result<()> {
    let wait = i32::try_from(wait.as_micros().div_ceil(1000)).unwrap_or(i32::MAX);
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) };
    if ready >= 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.kind() != ErrorKind::Interrupted {
        return Err(error);
    }
    fds.iter_mut().for_each(|fd| fd.revents = 0);
    Ok(())
}

fn unacknowledged(stream: &TcpStream) -> bool {
    let mut bytes: libc::c_int = 0;
    let result = unsafe { libc::ioctl(stream.as_raw_fd(), libc::TIOCOUTQ, &raw mut bytes) };
    result != 0 || bytes != 0
}

fn limit_send_buffer(stream: &TcpStream) -> io::Result<()> {
    let size: libc::c_int = voice::SEND_BUFFER;
    let result = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            (&raw const size).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn server_info() -> String {
    format!("opendot-agent {}", env!("CARGO_PKG_VERSION"))
}

pub(crate) fn fnv1_hash(text: &str) -> u32 {
    text.bytes().fold(2_166_136_261u32, |hash, byte| {
        hash.wrapping_mul(16_777_619) ^ u32::from(byte)
    })
}

fn device_info(identity: &Identity, voice_features: u64) -> Vec<u8> {
    Message::default()
        .string(2, &identity.name)
        .string(3, &identity.mac.to_string())
        .string(6, MODEL)
        .string(8, PROJECT_NAME)
        .string(9, env!("CARGO_PKG_VERSION"))
        .string(12, MANUFACTURER)
        .string(13, &identity.name)
        .uint(17, voice_features)
        .into_bytes()
}

fn uptime_entity() -> Vec<u8> {
    Message::default()
        .string(1, UPTIME_OBJECT_ID)
        .fixed32(2, fnv1_hash(UPTIME_OBJECT_ID))
        .string(3, "Uptime")
        .string(5, "mdi:timer-outline")
        .string(6, "s")
        .string(9, "duration")
        .uint(10, STATE_CLASS_TOTAL_INCREASING)
        .uint(13, ENTITY_CATEGORY_DIAGNOSTIC)
        .into_bytes()
}

fn uptime_state(seconds: Option<u64>) -> Vec<u8> {
    let message = Message::default().fixed32(1, fnv1_hash(UPTIME_OBJECT_ID));
    match seconds {
        Some(seconds) => message.float(2, seconds as f32),
        None => message.bool(3, true),
    }
    .into_bytes()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        panic::{self, AssertUnwindSafe},
        sync::{Barrier, atomic::AtomicU64},
    };

    pub(crate) fn identity() -> Identity {
        Identity::new(None, Mac::parse("02:00:00:ab:cd:ef").unwrap()).unwrap()
    }

    #[test]
    fn enable_voice_registers_notice_diagnostics() {
        let voice = Arc::new(Voice::synthetic());
        let mut config = Config::new(identity(), Arc::new(|| None));
        config.enable_voice(Arc::clone(&voice)).unwrap();
        assert!(config.diagnostics.is_some());
        assert!(config.enable_voice(Arc::new(Voice::synthetic())).is_err());
        assert!(Arc::ptr_eq(config.voice.as_ref().unwrap(), &voice));
        assert!(!voice.observe(|_| {}));
    }

    #[test]
    fn enable_voice_keeps_the_panel_publisher() {
        let voice = Arc::new(Voice::synthetic());
        assert!(voice.observe(|_| {}));
        let panel = Arc::new(Diagnostics::default());
        let mut config = Config::new(identity(), Arc::new(|| None));
        config.diagnostics = Some(Arc::clone(&panel));
        config.enable_voice(voice).unwrap();
        assert!(Arc::ptr_eq(config.diagnostics.as_ref().unwrap(), &panel));
    }

    #[test]
    fn enable_voice_rejects_a_conflicting_observer_without_mutation() {
        let voice = Arc::new(Voice::synthetic());
        assert!(voice.observe(|_| {}));
        let mut config = Config::new(identity(), Arc::new(|| None));
        assert_eq!(
            config.enable_voice(Arc::clone(&voice)).unwrap_err(),
            "the voice satellite already has an observer"
        );
        assert!(config.voice.is_none());
        assert!(config.diagnostics.is_none());
    }

    #[test]
    fn mac_and_name() {
        let mac = Mac::parse("02:00:00:ab:cd:ef\n").unwrap();
        assert_eq!(mac.to_string(), "02:00:00:AB:CD:EF");
        assert_eq!(identity().name, "opendot-abcdef");
        for bad in [
            "",
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "02:00:00:ab:cd",
            "02-00-00-ab-cd-ef",
            "02:00:00:ab:cd:ef:01",
            "+2:00:00:ab:cd:ef",
            "02:00:00:ab:cd:-0",
        ] {
            assert_eq!(Mac::parse(bad), None, "{bad}");
        }
        for bad in ["", "Echo", "-echo", "echo-", "echo_1", &"a".repeat(32)] {
            assert!(
                Identity::new(Some(bad.into()), mac.clone()).is_err(),
                "{bad}"
            );
        }
        assert!(Mac::from_interface("../etc").is_err());
    }

    #[test]
    fn uptime_key_matches_esphome_hash() {
        assert_eq!(fnv1_hash(""), 2_166_136_261);
        assert_eq!(fnv1_hash("a"), 0x050c_5d7e);
        assert_eq!(uptime_state(None)[5..], [0x18, 1]);
    }

    #[test]
    fn refuses_non_loopback() {
        let config = Config::new(identity(), Arc::new(|| Some(1)));
        for addr in ["0.0.0.0:6053", "192.0.2.1:6053", "[::]:6053"] {
            assert!(
                Server::bind(addr.parse().unwrap(), config.clone()).is_err(),
                "{addr}"
            );
            assert!(check_listen(addr.parse().unwrap(), true).is_ok(), "{addr}");
        }
        assert!(check_listen("[::1]:6053".parse().unwrap(), false).is_ok());
    }

    struct Client(TcpStream, Vec<u8>);

    impl Client {
        fn connect(addr: SocketAddr) -> Self {
            let stream = TcpStream::connect(addr).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            Self(stream, Vec::new())
        }

        fn send(&mut self, kind: u32, payload: &[u8]) {
            self.0.write_all(&encode_frame(kind, payload)).unwrap();
        }

        fn receive(&mut self) -> Option<Frame> {
            let mut chunk = [0u8; 256];
            loop {
                if let Some((frame, used)) = parse_frame(&self.1).unwrap() {
                    self.1.drain(..used);
                    return Some(frame);
                }
                match self.0.read(&mut chunk) {
                    Ok(0) => return None,
                    Ok(read) => self.1.extend_from_slice(&chunk[..read]),
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                        ) =>
                    {
                        return None;
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        }

        fn expect(&mut self, kind: u32) -> Vec<u8> {
            let frame = self.receive().expect("connection closed");
            assert_eq!(frame.kind, kind);
            frame.payload
        }
    }

    pub(crate) fn start(config: Config) -> SocketAddr {
        start_counted(config).0
    }

    #[cfg(feature = "announce")]
    pub(crate) fn start_once(config: Config) -> (SocketAddr, thread::JoinHandle<()>) {
        let server = Server::bind((std::net::Ipv4Addr::LOCALHOST, 0).into(), config).unwrap();
        let addr = server.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (stream, _) = server.listener.accept().unwrap();
            let reason = Connection::new(stream, &server.config, Instant::now())
                .run()
                .unwrap();
            assert_eq!(reason, "peer closed");
        });
        (addr, handle)
    }

    pub(crate) fn start_counted(config: Config) -> (SocketAddr, Arc<AtomicUsize>) {
        let server = Server::bind("127.0.0.1:0".parse().unwrap(), config).unwrap();
        let addr = server.local_addr().unwrap();
        let clients = Arc::clone(&server.clients);
        thread::spawn(move || server.run());
        (addr, clients)
    }

    pub(crate) fn wait_for_free_slots(clients: &AtomicUsize) {
        wait_for_clients(clients, 0);
    }

    fn wait_for_clients(clients: &AtomicUsize, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while clients.load(Ordering::SeqCst) != count {
            assert!(Instant::now() < deadline, "client slots are still held");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn session_and_reconnect() {
        let reads = AtomicU64::new(42);
        let mut config = Config::new(
            identity(),
            Arc::new(move || Some(reads.fetch_add(1, Ordering::SeqCst))),
        );
        config.state_interval = Duration::from_millis(200);
        let addr = start(config);

        let mut client = Client::connect(addr);
        client.send(
            HELLO_REQUEST,
            &Message::default().string(1, "test").into_bytes(),
        );
        let hello = client.expect(HELLO_RESPONSE);
        assert!(hello.windows(14).any(|w| w == b"opendot-abcdef"));
        client.send(DEVICE_INFO_REQUEST, &[]);
        let info = client.expect(DEVICE_INFO_RESPONSE);
        assert!(info.windows(17).any(|w| w == b"02:00:00:AB:CD:EF"));
        client.send(LIST_ENTITIES_REQUEST, &[]);
        assert_eq!(
            client.expect(LIST_ENTITIES_SENSOR_RESPONSE),
            uptime_entity()
        );
        client.expect(LIST_ENTITIES_DONE_RESPONSE);
        client.send(SUBSCRIBE_STATES_REQUEST, &[]);
        assert_eq!(client.expect(SENSOR_STATE_RESPONSE), uptime_state(Some(42)));
        assert_eq!(client.expect(SENSOR_STATE_RESPONSE), uptime_state(Some(43)));
        client.send(PING_REQUEST, &[]);
        while client.receive().unwrap().kind != PING_RESPONSE {}
        client.send(DISCONNECT_REQUEST, &[]);
        while client.receive().unwrap().kind != DISCONNECT_RESPONSE {}
        assert!(client.receive().is_none());

        let mut client = Client::connect(addr);
        client.send(HELLO_REQUEST, &[]);
        client.expect(HELLO_RESPONSE);
        drop(client);

        let mut client = Client::connect(addr);
        client.send(HELLO_REQUEST, &[]);
        client.expect(HELLO_RESPONSE);
    }

    #[test]
    fn protocol_violations_close() {
        let mut config = Config::new(identity(), Arc::new(|| None));
        config.hello_timeout = Duration::from_millis(200);
        config.keepalive = Duration::from_millis(100);
        config.idle_timeout = Duration::from_millis(300);
        let addr = start(config);

        let mut client = Client::connect(addr);
        client.send(DEVICE_INFO_REQUEST, &[]);
        assert!(client.receive().is_none());

        let mut client = Client::connect(addr);
        client.0.write_all(&[0x01, 0x00, 0x00]).unwrap();
        assert!(client.receive().is_none());

        let mut client = Client::connect(addr);
        assert!(client.receive().is_none());

        let mut client = Client::connect(addr);
        client.send(HELLO_REQUEST, &[]);
        client.expect(HELLO_RESPONSE);
        client.expect(PING_REQUEST);
        assert!(client.receive().is_none());
    }

    #[test]
    fn partial_data_does_not_extend_the_hello_deadline() {
        let mut config = Config::new(identity(), Arc::new(|| None));
        config.hello_timeout = Duration::from_millis(300);
        let addr = start(config);

        let mut client = Client::connect(addr);
        let started = Instant::now();
        let mut writer = client.0.try_clone().unwrap();
        thread::spawn(move || {
            if writer
                .write_all(&[0x00, 0x80, 0x08, HELLO_REQUEST as u8])
                .is_err()
            {
                return;
            }
            for _ in 0..250 {
                thread::sleep(Duration::from_millis(20));
                if writer.write_all(&[0]).is_err() {
                    return;
                }
            }
        });
        assert!(client.receive().is_none());
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(250), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    }

    #[test]
    fn client_slots_are_released() {
        let clients = Arc::new(AtomicUsize::new(0));
        let slots: Vec<_> = (0..MAX_CLIENTS)
            .map(|_| ClientSlot::acquire(&clients).unwrap())
            .collect();
        assert!(ClientSlot::acquire(&clients).is_none());
        assert_eq!(clients.load(Ordering::SeqCst), MAX_CLIENTS);
        drop(slots);
        assert_eq!(clients.load(Ordering::SeqCst), 0);
        let slot = ClientSlot::acquire(&clients).unwrap();
        let spawned = thread::Builder::new()
            .stack_size(1 << 62)
            .spawn(move || drop(slot));
        assert!(spawned.is_err());
        assert_eq!(clients.load(Ordering::SeqCst), 0);
    }

    pub(crate) const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
    const OTHER_KEY: &str = "HxwdHhscGxoZGBcWFRQTEhEQDw4NDAsKCQgHBgUEAwI=";

    fn decode_key(text: &str) -> [u8; 32] {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .unwrap()
            .try_into()
            .unwrap()
    }

    pub(crate) fn noise_config() -> Config {
        let mut config = Config::new(identity(), Arc::new(|| Some(7)));
        let line = format!("02:00:00:ab:cd:ef {KEY}");
        config.encryption = Some(Arc::new(NoiseKey::parse(&line, &identity().mac).unwrap()));
        config
    }

    pub(crate) struct NoiseClient {
        stream: TcpStream,
        buffer: Vec<u8>,
        transport: Option<snow::TransportState>,
        pub(crate) answers_pings: bool,
    }

    impl NoiseClient {
        pub(crate) fn connect(addr: SocketAddr) -> Self {
            let stream = TcpStream::connect(addr).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            Self {
                stream,
                buffer: Vec::new(),
                transport: None,
                answers_pings: true,
            }
        }

        pub(crate) fn limit_receive_buffer(&self) {
            let size: libc::c_int = 4096;
            let result = unsafe {
                libc::setsockopt(
                    self.stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVBUF,
                    (&raw const size).cast(),
                    size_of::<libc::c_int>() as libc::socklen_t,
                )
            };
            assert_eq!(result, 0);
        }

        pub(crate) fn is_quiet(&self, time: Duration) -> bool {
            self.stream.set_read_timeout(Some(time)).unwrap();
            let result = self.stream.peek(&mut [0]);
            self.stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            result.is_err_and(|e| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
        }

        fn frame(&mut self) -> Option<Vec<u8>> {
            let mut chunk = [0u8; 512];
            loop {
                if self.buffer.len() >= 3 {
                    assert_eq!(self.buffer[0], 0x01);
                    let length = usize::from(u16::from_be_bytes([self.buffer[1], self.buffer[2]]));
                    if self.buffer.len() >= 3 + length {
                        let frame = self.buffer[3..3 + length].to_vec();
                        self.buffer.drain(..3 + length);
                        return Some(frame);
                    }
                }
                match self.stream.read(&mut chunk) {
                    Ok(0) => return None,
                    Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                        ) =>
                    {
                        return None;
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        }

        pub(crate) fn handshake(&mut self, key: &str) -> Result<Vec<u8>, Vec<u8>> {
            let (mut initiator, bytes) = Self::opening(key);
            self.stream.write_all(&bytes).unwrap();
            let hello = self.frame().expect("server hello");
            let reply = self.frame().expect("handshake reply");
            if reply[0] != 0x00 {
                return Err(reply);
            }
            let mut message = [0u8; 128];
            initiator.read_message(&reply[1..], &mut message).unwrap();
            self.transport = Some(initiator.into_transport_mode().unwrap());
            Ok(hello)
        }

        fn is_refused(addr: SocketAddr) -> bool {
            let mut client = Self::connect(addr);
            let _ = client.stream.write_all(&Self::opening(KEY).1);
            client.frame().is_none()
        }

        fn opening(key: &str) -> (snow::HandshakeState, Vec<u8>) {
            let mut initiator =
                snow::Builder::new("Noise_NNpsk0_25519_ChaChaPoly_SHA256".parse().unwrap())
                    .psk(0, &decode_key(key))
                    .unwrap()
                    .prologue(b"NoiseAPIInit\x00\x00")
                    .unwrap()
                    .build_initiator()
                    .unwrap();
            let mut message = [0u8; 128];
            let length = initiator.write_message(&[], &mut message).unwrap();
            let mut bytes = vec![0x01, 0x00, 0x00, 0x01];
            bytes.extend_from_slice(&((length + 1) as u16).to_be_bytes());
            bytes.push(0x00);
            bytes.extend_from_slice(&message[..length]);
            (initiator, bytes)
        }

        pub(crate) fn send(&mut self, kind: u16, payload: &[u8]) {
            self.try_send(kind, payload).unwrap();
        }

        fn try_send(&mut self, kind: u16, payload: &[u8]) -> io::Result<()> {
            let mut plain = kind.to_be_bytes().to_vec();
            plain.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            plain.extend_from_slice(payload);
            let mut sealed = vec![0u8; plain.len() + 16];
            let length = self
                .transport
                .as_mut()
                .unwrap()
                .write_message(&plain, &mut sealed)
                .unwrap();
            let mut bytes = vec![0x01];
            bytes.extend_from_slice(&(length as u16).to_be_bytes());
            bytes.extend_from_slice(&sealed[..length]);
            self.stream.write_all(&bytes)
        }

        pub(crate) fn receive(&mut self) -> Option<(u32, Vec<u8>)> {
            loop {
                let (kind, payload) = self.receive_any()?;
                if kind != PING_REQUEST || !self.answers_pings {
                    return Some((kind, payload));
                }
                let _ = self.try_send(PING_RESPONSE as u16, &[]);
            }
        }

        fn receive_any(&mut self) -> Option<(u32, Vec<u8>)> {
            let frame = self.frame()?;
            let mut plain = vec![0u8; frame.len()];
            let length = self
                .transport
                .as_mut()
                .unwrap()
                .read_message(&frame, &mut plain)
                .unwrap();
            let kind = u32::from(u16::from_be_bytes([plain[0], plain[1]]));
            let data_len = usize::from(u16::from_be_bytes([plain[2], plain[3]]));
            assert_eq!(data_len, length - 4);
            Some((kind, plain[4..length].to_vec()))
        }

        pub(crate) fn expect(&mut self, kind: u32) -> Vec<u8> {
            let (received, payload) = self.receive().expect("connection closed");
            assert_eq!(received, kind);
            payload
        }

        fn session(&mut self) {
            let hello = self.handshake(KEY).unwrap();
            assert_eq!(hello, b"\x01opendot-abcdef\x00020000abcdef\x00");
            self.send(HELLO_REQUEST as u16, &[]);
            self.expect(HELLO_RESPONSE);
            self.send(DEVICE_INFO_REQUEST as u16, &[]);
            assert_eq!(
                self.expect(DEVICE_INFO_RESPONSE),
                device_info(&identity(), 0)
            );
            self.send(SUBSCRIBE_STATES_REQUEST as u16, &[]);
            assert_eq!(self.expect(SENSOR_STATE_RESPONSE), uptime_state(Some(7)));
        }
    }

    #[cfg(feature = "announce-https")]
    fn maintenance_dir() -> std::path::PathBuf {
        use std::os::unix::fs::DirBuilderExt;
        let dir = std::env::temp_dir().join(format!(
            "opendot-clock-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    #[cfg(all(feature = "announce-https", opendot_maintenance))]
    #[test]
    #[ignore = "requires tools/ha-maintenance-time-check.py"]
    fn maintenance_time_from_home_assistant() {
        use std::{fs, io::Write, sync::atomic::AtomicBool};
        let path = std::path::PathBuf::from(std::env::var_os("OPENDOT_LAB_TIME_KEY").unwrap());
        let mac = Mac([2, 0, 0, 0, 0, 1]);
        let mut config = Config::new(Identity::new(None, mac).unwrap(), Arc::new(|| Some(7)));
        config.encryption = Some(Arc::new(
            NoiseKey::load(&path, &config.identity.mac).unwrap(),
        ));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        config.maintenance = Some(tx);
        let (addr, slots) = start_counted(config);
        println!("LAB time port={}", addr.port());
        io::stdout().flush().unwrap();
        let clock = rx.recv_timeout(Duration::from_secs(15)).unwrap();
        let id = fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .unwrap()
            .trim()
            .replace('-', "");
        assert_eq!(id.len(), 32);
        let boot = std::array::from_fn(|i| u8::from_str_radix(&id[i * 2..i * 2 + 2], 16).unwrap());
        let uptime = || {
            Duration::from_secs_f64(
                fs::read_to_string("/proc/uptime")
                    .unwrap()
                    .split_whitespace()
                    .next()
                    .unwrap()
                    .parse()
                    .unwrap(),
            )
        };
        let sample = clock
            .maintenance_sample(boot, || Some(uptime()), &AtomicBool::new(false))
            .unwrap();
        let now = bootctl_ubi::maintenance::project_time(Some(sample), &boot, uptime()).unwrap();
        let dir = maintenance_dir();
        assert!(bootctl_ubi::scrub::poll_saved(&dir, now, || Ok(())).unwrap());
        assert!(!bootctl_ubi::scrub::poll_saved(&dir, now, || panic!("duplicate scan")).unwrap());
        fs::remove_file(dir.join("weekly")).unwrap();
        fs::remove_dir(dir).unwrap();
        println!("LAB time epoch={}", now.as_secs());
        io::stdout().flush().unwrap();
        wait_for_free_slots(&slots);
    }

    #[cfg(all(feature = "announce-https", opendot_maintenance))]
    fn weekly_service(root: &std::path::Path, phase: &str) {
        use std::{
            fs,
            io::{BufRead, BufReader, Write},
            os::unix::fs::OpenOptionsExt,
            process::{Command, Stdio},
        };
        let mac = identity().mac.to_string();
        let key = root.join(format!("noise-{phase}"));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&key)
            .unwrap();
        writeln!(file, "{mac} {KEY}").unwrap();
        drop(file);
        let mut child = Command::new("/weekly")
            .args([
                "serve",
                "--listen",
                &SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0)).to_string(),
                "--mac",
                &mac,
                "--encryption-key-file",
            ])
            .arg(key)
            .arg("--weekly-lab")
            .arg(root)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap())
            .lines()
            .map(Result::unwrap);
        let banner = lines.next().unwrap();
        if matches!(phase, "unmounted" | "readonly") {
            assert!(
                banner.contains("requires the writable lab_weekly UBIFS mount"),
                "{banner}"
            );
            assert_eq!(child.wait().unwrap().code(), Some(1));
            return;
        }
        let addr: SocketAddr = banner
            .split_once(" on ")
            .unwrap_or_else(|| panic!("{banner}"))
            .1
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(addr.ip().is_loopback());
        let subscribe = || {
            let mut client = NoiseClient::connect(addr);
            client.handshake(KEY).unwrap();
            client.send(HELLO_REQUEST as u16, &[]);
            client.expect(HELLO_RESPONSE);
            client.send(SUBSCRIBE_STATES_REQUEST as u16, &[]);
            client.expect(SENSOR_STATE_RESPONSE);
            client.expect(session_time::REQUEST);
            client
        };
        let checkpoint = root.join("service/weekly");
        let weekly_line = |mut lines: &mut dyn Iterator<Item = String>| {
            Iterator::find(&mut lines, |line| line.starts_with("weekly:")).unwrap()
        };
        let report = |lines: &mut dyn Iterator<Item = String>, epoch, expected| {
            let mut client = subscribe();
            client.send(
                session_time::RESPONSE as u16,
                &session_time::tests::response(epoch),
            );
            assert_eq!(weekly_line(lines), expected);
            client
        };
        let mut older = None;
        match phase {
            "service" => {
                older = Some(report(
                    &mut lines,
                    1_800_000_000,
                    "weekly: verified both boot volumes",
                ));
            }
            "after-success" => drop(report(&mut lines, 1_800_000_060, "weekly: not due")),
            "after-attempt" => drop(report(&mut lines, 1_800_604_860, "weekly: not due")),
            "remounted" => (),
            _ => panic!("unknown weekly service phase"),
        }
        let saved = fs::read(&checkpoint).unwrap();
        let _silent = older.as_mut().map(|older| {
            let silent = subscribe();
            let deadline = Instant::now() + Duration::from_secs(20);
            let requested = panic::catch_unwind(AssertUnwindSafe(|| {
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    assert!(!left.is_zero(), "no time request reached the older client");
                    older.stream.set_read_timeout(Some(left)).unwrap();
                    let (kind, _) = older.receive().expect("older client closed");
                    if kind == session_time::REQUEST {
                        break;
                    }
                    assert_eq!(kind, SENSOR_STATE_RESPONSE);
                }
            }));
            if requested.is_err() {
                assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
                let status = child.wait().unwrap();
                panic!(
                    "no fallback time request {status} {:?}",
                    lines.by_ref().collect::<Vec<_>>()
                );
            }
            older.send(
                session_time::RESPONSE as u16,
                &session_time::tests::response(1_800_000_060),
            );
            assert_eq!(weekly_line(&mut lines), "weekly: not due");
            assert_eq!(fs::read(&checkpoint).unwrap(), saved);
            silent
        });
        drop(report(&mut lines, 1_900_000_000, "weekly: not due"));
        assert_eq!(fs::read(&checkpoint).unwrap(), saved);
        let pending = subscribe();
        assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
        let status = child.wait().unwrap();
        assert!(status.success(), "{status} {:?}", lines.collect::<Vec<_>>());
        drop(pending);
        assert!(lines.any(|line| line == "stopped"));
        assert_eq!(fs::read(&checkpoint).unwrap(), saved);
    }

    #[cfg(all(feature = "announce-https", opendot_maintenance))]
    #[test]
    #[ignore = "requires the synthetic NAND guest and its installed signed list"]
    fn maintenance_guest_scan() {
        use bootctl::{RunningSystem, confirm::VerifyingKey, identity::unhex};
        use bootctl_ubi::{maintenance::Approvals, scrub::WEEK};
        use std::{fs, io::ErrorKind, path::PathBuf, sync::atomic::AtomicBool};
        let root = PathBuf::from(std::env::var_os("OPENDOT_SCAN").unwrap());
        let running = RunningSystem::read_from(
            &root.join("chosen"),
            &root.join("uuid"),
            &root.join("stage1"),
        )
        .unwrap();
        let phase = std::env::var("OPENDOT_SCAN_PHASE").unwrap();
        if matches!(
            phase.as_str(),
            "service" | "remounted" | "unmounted" | "readonly" | "after-success" | "after-attempt"
        ) {
            weekly_service(&root, &phase);
            println!("LAB scan {:?} {phase}", running.boot().slot);
            return;
        }
        let key =
            VerifyingKey::from_bytes(&unhex(&std::env::var("OPENDOT_APPROVER").unwrap()).unwrap())
                .unwrap();
        let installed = PathBuf::from(std::env::var_os("OPENDOT_APPROVED").unwrap());
        let dir = root.join("schedule");
        if phase == "initial" {
            fs::create_dir(&dir).unwrap();
        }
        let checkpoint = dir.join("weekly");
        let mut config = noise_config();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        config.maintenance = Some(tx);
        let (addr, slots) = start_counted(config);
        assert!(addr.is_ipv4() && addr.ip().is_loopback());
        let connect = || {
            let mut client = NoiseClient::connect(addr);
            client.session();
            (client, rx.recv_timeout(Duration::from_secs(5)).unwrap())
        };
        let cancel = AtomicBool::new(false);
        let tick = |clock: &session_time::Clock, list: &std::path::Path, seconds| {
            clock.maintain(
                &running,
                Approvals {
                    approver: &key,
                    list,
                },
                &dir,
                || Some(Duration::from_secs(seconds)),
                &cancel,
            )
        };
        if phase == "initial" {
            let (mut client, clock) = connect();
            thread::scope(|s| {
                let pending = s.spawn(|| tick(&clock, &installed, 4));
                client.expect(session_time::REQUEST);
                drop(client);
                assert_eq!(
                    pending.join().unwrap().unwrap_err().kind(),
                    ErrorKind::NotConnected
                );
            });
            wait_for_free_slots(&slots);
        }
        let (mut client, clock) = connect();
        let mut poll = |list: &std::path::Path, seconds, epoch| {
            thread::scope(|s| {
                let pending = s.spawn(|| tick(&clock, list, seconds));
                client.expect(session_time::REQUEST);
                client.send(
                    session_time::RESPONSE as u16,
                    &session_time::tests::response(epoch),
                );
                pending.join().unwrap()
            })
        };
        let base = 1_800_000_000u32;
        let week = WEEK.as_secs();
        let due = 10 + 2 * week;
        let retry = due + 3600;
        let epoch = |at: u64| base + (at - 10) as u32;
        match phase.as_str() {
            "initial" => {
                assert_eq!(
                    poll(&installed, 5, 0).unwrap_err().kind(),
                    ErrorKind::InvalidData
                );
                for name in ["missing", "ambiguous", "wrong"] {
                    let error = poll(&root.join(name), 6, base).unwrap_err();
                    assert_eq!(error.kind(), ErrorKind::InvalidData);
                    assert_eq!(error.to_string(), "missing or ambiguous maintenance build");
                }
                assert!(!checkpoint.try_exists().unwrap());
                assert!(poll(&installed, 10, base).unwrap());
                let first = fs::read(&checkpoint).unwrap();
                assert!(!poll(&installed, 9 + week, base + 100 * week as u32).unwrap());
                assert_eq!(fs::read(&checkpoint).unwrap(), first);
                assert!(poll(&installed, 10 + week, base + week as u32).unwrap());
                assert_ne!(fs::read(&checkpoint).unwrap(), first);
            }
            "unreadable" => {
                let success = fs::read(&checkpoint).unwrap();
                let error = poll(&installed, due, epoch(due)).unwrap_err();
                assert_eq!(error.raw_os_error(), Some(libc::EBADMSG));
                assert_ne!(fs::read(&checkpoint).unwrap(), success);
            }
            "early" => {
                let attempt = fs::read(&checkpoint).unwrap();
                assert!(!poll(&installed, retry - 1, base + 100 * week as u32).unwrap());
                assert_eq!(fs::read(&checkpoint).unwrap(), attempt);
            }
            "retry" => {
                let attempt = fs::read(&checkpoint).unwrap();
                assert!(poll(&installed, retry, epoch(retry)).unwrap());
                let success = fs::read(&checkpoint).unwrap();
                assert_ne!(success, attempt);
                assert!(!poll(&installed, retry + week - 1, epoch(retry + week - 1)).unwrap());
                assert_eq!(fs::read(&checkpoint).unwrap(), success);
            }
            _ => panic!("unknown scan phase"),
        }
        drop(client);
        wait_for_free_slots(&slots);
        println!("LAB scan {:?} {phase}", running.boot().slot);
    }

    #[cfg(all(feature = "announce-https", opendot_maintenance))]
    #[test]
    #[ignore = "requires the simulated OPENDOT_LAB_BOOT, OPENDOT_LAB_UPTIME and OPENDOT_LAB_EPOCH"]
    fn maintenance_guest_clock() {
        use session_time::Missing;
        use std::{io::Write, sync::atomic::AtomicBool};
        let input = |name| std::env::var(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        let id = input("OPENDOT_LAB_BOOT");
        assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
        let boot: [u8; 16] =
            std::array::from_fn(|i| u8::from_str_radix(&id[i * 2..i * 2 + 2], 16).unwrap());
        let uptime = Duration::from_secs(input("OPENDOT_LAB_UPTIME").parse().unwrap());
        let epoch = match input("OPENDOT_LAB_EPOCH").as_str() {
            "disconnect" => None,
            seconds => Some(seconds.parse::<u32>().unwrap()),
        };
        let mut config = noise_config();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        config.maintenance = Some(tx);
        let (addr, slots) = start_counted(config);
        assert!(addr.is_ipv4() && addr.ip().is_loopback());
        let mut client = NoiseClient::connect(addr);
        client.session();
        let clock = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let pending = thread::spawn(move || {
            clock.maintenance_sample(boot, || Some(uptime), &AtomicBool::new(false))
        });
        client.expect(session_time::REQUEST);
        let result = if let Some(epoch) = epoch {
            client.send(
                session_time::RESPONSE as u16,
                &session_time::tests::response(epoch),
            );
            let result = pending.join().unwrap();
            drop(client);
            result
        } else {
            drop(client);
            pending.join().unwrap()
        };
        wait_for_free_slots(&slots);
        let outcome = match (epoch, result) {
            (Some(_), Ok(sample)) => {
                let boot: String = sample.boot_id.iter().map(|b| format!("{b:02x}")).collect();
                let uptime = sample.uptime.as_secs();
                format!("{boot} {uptime} {}", sample.epoch_seconds)
            }
            (Some(_), Err(Missing::Invalid)) => "invalid".into(),
            (None, Err(Missing::Unanswered)) => "disconnected".into(),
            (_, result) => panic!("unexpected outcome: {:?}", result.err()),
        };
        let mut out = io::stdout().lock();
        write!(out, "\nLAB sample {outcome}\n").unwrap();
        out.flush().unwrap();
    }

    #[cfg(feature = "announce-https")]
    #[test]
    fn maintenance_needs_an_encrypted_subscription() {
        let mut config = noise_config();
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        config.maintenance = Some(tx);
        let addr = start(config.clone());
        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        client.send(HELLO_REQUEST as u16, &[]);
        client.expect(HELLO_RESPONSE);
        assert!(rx.try_recv().is_err());
        for _ in 0..2 {
            client.send(SUBSCRIBE_STATES_REQUEST as u16, &[]);
            client.expect(SENSOR_STATE_RESPONSE);
        }
        rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        config.encryption = None;
        let mut plain = Client::connect(start(config));
        plain.send(HELLO_REQUEST, &[]);
        plain.expect(HELLO_RESPONSE);
        plain.send(SUBSCRIBE_STATES_REQUEST, &[]);
        plain.expect(SENSOR_STATE_RESPONSE);
        assert!(rx.try_recv().is_err());
    }

    #[cfg(feature = "announce-https")]
    #[test]
    fn a_time_request_nobody_answers_is_fenced_off_by_a_ping() {
        use std::sync::atomic::AtomicBool;
        let mut config = noise_config();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        config.maintenance = Some(tx);
        let (addr, _slots) = start_counted(config);
        let mut client = NoiseClient::connect(addr);
        client.session();
        client.answers_pings = false;
        let clock = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let ask = || {
            let clock = Arc::clone(&clock);
            thread::spawn(move || clock.sample(&AtomicBool::new(false)))
        };
        let answer = |client: &mut NoiseClient, epoch| {
            client.send(
                session_time::RESPONSE as u16,
                &session_time::tests::response(epoch),
            );
        };
        let first = ask();
        client.expect(session_time::REQUEST);
        assert!(first.join().unwrap().is_err());
        thread::sleep(Duration::from_millis(30));
        let second = ask();
        client.expect(PING_REQUEST);
        answer(&mut client, 1_800_000_000);
        client.send(PING_RESPONSE as u16, &[]);
        client.expect(session_time::REQUEST);
        answer(&mut client, 1_800_000_007);
        assert_eq!(
            second.join().unwrap().unwrap().now().as_secs(),
            1_800_000_007
        );
    }

    #[cfg(feature = "announce-https")]
    #[test]
    fn maintenance_reconnects_with_fresh_time_across_boots() {
        use bootctl_ubi::{maintenance::project_time, scrub::poll_saved};
        use session_time::Missing;
        use std::{fs, sync::atomic::AtomicBool};
        let mut config = noise_config();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        config.maintenance = Some(tx);
        let (addr, slots) = start_counted(config);
        let connect = || {
            let mut client = NoiseClient::connect(addr);
            client.session();
            (client, rx.recv_timeout(Duration::from_secs(5)).unwrap())
        };
        let request = |clock: &Arc<Clock>, boot| {
            let clock = Arc::clone(clock);
            thread::spawn(move || {
                clock.maintenance_sample(
                    [boot; 16],
                    || Some(Duration::from_secs(10)),
                    &AtomicBool::new(false),
                )
            })
        };
        let answer = |client: &mut NoiseClient, clock: &Arc<Clock>, boot, epoch| {
            let handle = request(clock, boot);
            client.expect(session_time::REQUEST);
            client.send(
                session_time::RESPONSE as u16,
                &session_time::tests::response(epoch),
            );
            handle.join().unwrap()
        };
        let (mut client, clock) = connect();
        assert!(matches!(
            answer(&mut client, &clock, 1, 0),
            Err(Missing::Invalid)
        ));
        let epoch = 1_800_000_000;
        let first = answer(&mut client, &clock, 1, epoch).unwrap();
        let pending = request(&clock, 1);
        client.expect(session_time::REQUEST);
        drop(client);
        wait_for_free_slots(&slots);
        assert!(matches!(pending.join().unwrap(), Err(Missing::Unanswered)));
        let (mut client, fresh) = connect();
        assert!(matches!(
            request(&clock, 2).join().unwrap(),
            Err(Missing::Unanswered)
        ));
        let second = answer(&mut client, &fresh, 2, epoch + 604799).unwrap();
        let dir = maintenance_dir();
        let poll = |sample, boot, secs| {
            let now = project_time(Some(sample), &[boot; 16], Duration::from_secs(secs))?;
            poll_saved(&dir, now, || Ok(()))
        };
        assert!(poll(first, 1, 10).unwrap());
        assert!(poll(first, 2, 10).is_err());
        assert!(!poll(second, 2, 10).unwrap());
        assert!(poll(second, 2, 11).unwrap());
        fs::remove_file(dir.join("weekly")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn noise_session_reconnect_and_concurrency() {
        let (addr, slots) = start_counted(noise_config());
        let mut client = NoiseClient::connect(addr);
        client.session();
        client.send(DISCONNECT_REQUEST as u16, &[]);
        client.expect(DISCONNECT_RESPONSE);
        assert!(client.frame().is_none());
        wait_for_free_slots(&slots);

        let mut client = NoiseClient::connect(addr);
        client.session();
        assert_eq!(slots.load(Ordering::SeqCst), 1);
        drop(client);
        wait_for_free_slots(&slots);

        let mut clients: Vec<_> = (0..MAX_CLIENTS)
            .map(|_| NoiseClient::connect(addr))
            .collect();
        let workers: Vec<_> = clients
            .drain(..)
            .map(|mut client| {
                thread::spawn(move || {
                    client.session();
                    client
                })
            })
            .collect();
        let mut clients: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        assert_eq!(slots.load(Ordering::SeqCst), MAX_CLIENTS);
        assert!(NoiseClient::is_refused(addr));
        for client in &mut clients {
            client.send(PING_REQUEST as u16, &[]);
            client.expect(PING_RESPONSE);
        }
        drop(clients);
        wait_for_free_slots(&slots);
        NoiseClient::connect(addr).session();
    }

    #[test]
    fn fifth_client_is_refused_until_a_slot_is_free() {
        let mut config = noise_config();
        let never = Duration::from_secs(3600);
        config.state_interval = never;
        config.keepalive = never;
        config.idle_timeout = never;
        config.hello_timeout = never;
        config.handshake_timeout = never;
        let (addr, slots) = start_counted(config);

        let active = Arc::new(Barrier::new(MAX_CLIENTS + 1));
        let workers: Vec<_> = (0..MAX_CLIENTS)
            .map(|_| {
                let active = Arc::clone(&active);
                thread::spawn(move || {
                    let mut client = NoiseClient::connect(addr);
                    let result = panic::catch_unwind(AssertUnwindSafe(|| client.session()));
                    active.wait();
                    result.map(|()| client)
                })
            })
            .collect();
        active.wait();
        let mut clients: Vec<_> = workers
            .into_iter()
            .map(|w| {
                w.join()
                    .unwrap()
                    .expect("one of the first clients has no session")
            })
            .collect();

        for polite in [true, false] {
            assert_eq!(slots.load(Ordering::SeqCst), MAX_CLIENTS);
            assert!(
                NoiseClient::is_refused(addr),
                "the server answered client {}",
                MAX_CLIENTS + 1
            );
            assert_eq!(slots.load(Ordering::SeqCst), MAX_CLIENTS);
            for client in &mut clients {
                client.send(PING_REQUEST as u16, &[]);
                client.expect(PING_RESPONSE);
            }

            let mut leaving = clients.remove(0);
            if polite {
                leaving.send(DISCONNECT_REQUEST as u16, &[]);
                leaving.expect(DISCONNECT_RESPONSE);
                assert!(leaving.frame().is_none());
            }
            drop(leaving);
            wait_for_clients(&slots, MAX_CLIENTS - 1);
            let mut next = NoiseClient::connect(addr);
            next.session();
            clients.push(next);
        }
        assert!(NoiseClient::is_refused(addr));
        drop(clients);
        wait_for_free_slots(&slots);
    }

    #[test]
    fn noise_rejects_wrong_key_and_plaintext() {
        let addr = start(noise_config());

        let mut client = NoiseClient::connect(addr);
        let reply = client.handshake(OTHER_KEY).unwrap_err();
        assert_eq!(reply, b"\x01Handshake MAC failure");
        assert!(client.frame().is_none());

        let mut client = Client::connect(addr);
        client.send(HELLO_REQUEST, &[]);
        let mut reply = Vec::new();
        client.0.read_to_end(&mut reply).unwrap();
        assert_eq!(reply, b"\x01\x00\x13\x01Bad indicator byte");

        let mut client = NoiseClient::connect(addr);
        let mut huge = vec![0x01, 0x00, 0x00, 0x01, 0x01, 0x00];
        huge.extend_from_slice(&[0u8; 256]);
        client.stream.write_all(&huge).unwrap();
        client.frame().expect("server hello");
        assert_eq!(client.frame().unwrap(), b"\x01Bad handshake packet len");
        assert!(client.frame().is_none());

        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        client.send(HELLO_REQUEST as u16, &[]);
        client.expect(HELLO_RESPONSE);
        client.stream.write_all(&[0x01, 0x00, 0x14]).unwrap();
        client.stream.write_all(&[0xaa; 20]).unwrap();
        assert!(client.frame().is_none());

        NoiseClient::connect(addr).session();
    }

    #[test]
    fn noise_handshake_counts_against_the_hello_deadline() {
        let mut config = noise_config();
        config.hello_timeout = Duration::from_millis(300);
        let addr = start(config);
        let mut client = NoiseClient::connect(addr);
        let started = Instant::now();
        client.stream.write_all(&[0x01, 0x00, 0x00]).unwrap();
        client.frame().expect("server hello");
        assert!(client.frame().is_none());
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(250), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");

        let mut client = NoiseClient::connect(addr);
        let started = Instant::now();
        client.handshake(KEY).unwrap();
        assert!(client.frame().is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn unauthenticated_sessions_end_at_the_handshake_deadline() {
        let mut config = noise_config();
        config.hello_timeout = Duration::from_secs(10);
        config.handshake_timeout = Duration::from_millis(300);
        let (addr, slots) = start_counted(config);

        let holders: Vec<_> = (0..MAX_CLIENTS)
            .map(|_| {
                let mut client = NoiseClient::connect(addr);
                client.stream.write_all(&[0x01, 0x00, 0x00]).unwrap();
                client
            })
            .collect();
        let started = Instant::now();
        for mut client in holders {
            client.frame().expect("server hello");
            assert!(client.frame().is_none());
        }
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(250), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");

        wait_for_free_slots(&slots);
        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        thread::sleep(Duration::from_millis(600));
        client.send(HELLO_REQUEST as u16, &[]);
        client.expect(HELLO_RESPONSE);
    }

    #[test]
    fn a_full_socket_keeps_whole_frames_and_lets_the_stop_go_first() {
        const SIZE: usize = 10_000;
        const STOP: u32 = 90;
        let mut config = noise_config();
        config.voice = Some(Arc::new(Voice::synthetic()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (go, wait) = std::sync::mpsc::channel();
        let reader = thread::spawn(move || {
            let mut client = NoiseClient::connect(addr);
            client.limit_receive_buffer();
            client.handshake(KEY).unwrap();
            wait.recv().unwrap();
            client.send(PING_REQUEST as u16, &[]);
            wait.recv().unwrap();
            let mut received = Vec::new();
            loop {
                let (kind, payload) = client.receive().unwrap();
                if kind == DISCONNECT_RESPONSE {
                    return received;
                }
                if kind != STOP {
                    assert_eq!(payload, vec![kind as u8; SIZE]);
                }
                received.push(kind);
            }
        });

        let (stream, _) = listener.accept().unwrap();
        limit_send_buffer(&stream).unwrap();
        let mut connection = Connection::new(stream, &config, Instant::now());
        connection.voice = Some(config.voice.as_deref().unwrap().attach().unwrap());
        let mut chunk = [0u8; 1024];
        while !connection.noise.as_ref().unwrap().ready() {
            let read = connection.stream.read(&mut chunk).unwrap();
            connection.buffer.extend_from_slice(&chunk[..read]);
            assert!(connection.next_frame().unwrap().is_none());
        }
        let mut started = 100;
        loop {
            connection
                .send(started, &vec![started as u8; SIZE])
                .unwrap();
            if !connection.outbox.is_empty() {
                break;
            }
            started += 1;
            assert!(started < 200);
        }
        assert!(connection.outbox.started.len() < SIZE);
        assert!(connection.outbox.waiting.is_empty());
        assert!(!connection.writable().unwrap());
        for kind in [started + 1, started + 2] {
            connection.send(kind, &vec![kind as u8; SIZE]).unwrap();
        }
        connection.send_first(STOP, &[]).unwrap();
        connection.send(DISCONNECT_RESPONSE, &[]).unwrap();
        assert!(connection.outbox.is_full());
        go.send(()).unwrap();
        let mut fds = [poll_fd(connection.stream.as_raw_fd(), libc::POLLIN)];
        poll_all(&mut fds, Duration::from_secs(5)).unwrap();
        assert_eq!(fds[0].revents, libc::POLLIN);
        let brief = Duration::from_millis(50);
        assert!(!connection.poll(brief, Wait::default()).unwrap());
        go.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !connection.outbox.is_empty() {
            assert!(Instant::now() < deadline);
            connection
                .poll(Duration::from_secs(1), Wait::writable(deadline))
                .unwrap();
            connection.flush().unwrap();
        }
        assert!(connection.outbox.blocked.is_none());
        assert!(connection.poll(brief, Wait::default()).unwrap());
        let mut wanted: Vec<_> = (100..=started).collect();
        wanted.extend([STOP, started + 1, started + 2]);
        assert_eq!(reader.join().unwrap(), wanted);
    }

    fn slow_connection(work: impl FnOnce(TcpStream) + Send + 'static) {
        let mut config = Config::new(identity(), Arc::new(|| None));
        config.voice = Some(Arc::new(Voice::synthetic()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream.write_all(&encode_frame(HELLO_REQUEST, &[])).unwrap();
            work(stream);
        });
        let (stream, _) = listener.accept().unwrap();
        let mut connection = Connection::new(stream, &config, Instant::now());
        let end = connection.serve();
        client.join().unwrap();
        let held = connection.buffer.capacity();
        assert!(held <= 4096, "{held} bytes held, {end:?}");
        let waiting = connection.outbox.waiting.capacity();
        assert!(waiting <= 256, "{waiting} replies held, {end:?}");
    }

    #[test]
    fn frames_held_for_a_full_outbox_are_answered_without_new_input() {
        const ASKED: usize = 1000;
        for pause in [0, 20] {
            slow_connection(move |mut stream| {
                let mut sent = encode_frame(DEVICE_INFO_REQUEST, &[]).repeat(ASKED);
                sent.extend(encode_frame(PING_REQUEST, &[]));
                stream.write_all(&sent).unwrap();
                let mut heard = Vec::new();
                let mut answered = 0;
                loop {
                    while let Some((frame, used)) = parse_frame(&heard).unwrap() {
                        heard.drain(..used);
                        match frame.kind {
                            DEVICE_INFO_RESPONSE => answered += 1,
                            PING_RESPONSE => {
                                assert_eq!(answered, ASKED);
                                return;
                            }
                            _ => {}
                        }
                    }
                    thread::sleep(Duration::from_millis(pause));
                    let mut chunk = [0; 65536];
                    let read = stream.read(&mut chunk).expect("an answer in time");
                    assert_ne!(read, 0);
                    heard.extend_from_slice(&chunk[..read]);
                }
            });
        }
    }

    #[test]
    fn a_held_frame_is_answered_as_soon_as_the_outbox_empties() {
        const FILLER: u32 = 100;
        let mut config = Config::new(identity(), Arc::new(|| None));
        config.voice = Some(Arc::new(Voice::synthetic()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (stream, _) = listener.accept().unwrap();
        limit_send_buffer(&stream).unwrap();
        let mut connection = Connection::new(stream, &config, Instant::now());
        connection.voice = Some(config.voice.as_deref().unwrap().attach().unwrap());
        connection.greeted = true;
        while !connection.outbox.is_full() {
            connection.send(FILLER, &[0; 1000]).unwrap();
        }
        connection.buffer = encode_frame(PING_REQUEST, &[]);
        let reader = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            let mut heard = Vec::new();
            let mut chunk = vec![0; 1 << 20];
            loop {
                while let Some((frame, used)) = parse_frame(&heard).unwrap() {
                    heard.drain(..used);
                    if frame.kind == PING_RESPONSE {
                        return;
                    }
                }
                let read = client.read(&mut chunk).expect("an answer in time");
                assert_ne!(read, 0);
                heard.extend_from_slice(&chunk[..read]);
            }
        });
        let _ = connection.serve();
        reader.join().unwrap();
    }

    #[test]
    fn a_slow_reader_that_keeps_asking_does_not_grow_the_receive_buffer() {
        slow_connection(|mut stream| {
            let requests = encode_frame(LIST_ENTITIES_REQUEST, &[]).repeat(1000);
            let mut writer = stream.try_clone().unwrap();
            let writer = thread::spawn(move || while writer.write_all(&requests).is_ok() {});
            let mut chunk = [0; 4096];
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(1) {
                assert_ne!(stream.read(&mut chunk).unwrap(), 0);
                thread::sleep(Duration::from_millis(1));
            }
            stream.shutdown(std::net::Shutdown::Both).unwrap();
            writer.join().unwrap();
        });
    }

    #[test]
    fn a_client_that_never_reads_is_closed() {
        let mut config = noise_config();
        config.write_timeout = Duration::from_millis(500);
        config.voice = Some(Arc::new(Voice::synthetic()));
        let (addr, clients) = start_counted(config);
        let mut client = NoiseClient::connect(addr);
        client.limit_receive_buffer();
        client.handshake(KEY).unwrap();
        client.send(HELLO_REQUEST as u16, &[]);
        client.expect(HELLO_RESPONSE);
        let started = Instant::now();
        thread::spawn(
            move || {
                while client.try_send(DEVICE_INFO_REQUEST as u16, &[]).is_ok() {}
            },
        );
        wait_for_free_slots(&clients);
        assert!(started.elapsed() >= Duration::from_millis(500));
    }

    #[cfg(feature = "media-output")]
    struct Idle;

    #[cfg(feature = "media-output")]
    impl output::Playback for Idle {
        fn announce(&self, _: &str, _: output::Order) -> Result<(), String> {
            Ok(())
        }

        fn play(&self, _: &str, _: output::Order) -> Result<(), String> {
            Ok(())
        }

        fn enqueue(&self, _: &str, _: output::Order) -> Result<(), String> {
            Ok(())
        }

        fn transport(&self, _: output::Transport) {}

        fn stop(&self) {}
    }

    #[cfg(feature = "media-output")]
    #[test]
    fn a_problem_waits_for_a_client_that_takes_no_data_and_arrives_once() {
        const FILLER: u32 = 100;
        const END: u32 = 101;
        const SIZE: usize = 1500;
        let output = Arc::new(Output::default());
        let mut config = Config::new(identity(), Arc::new(|| None));
        config.voice = Some(Arc::new(Voice::synthetic()));
        config.output = Some(Arc::clone(&output));
        config.player = Some(Arc::new(Idle));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = Client::connect(listener.local_addr().unwrap());
        let (stream, _) = listener.accept().unwrap();
        limit_send_buffer(&stream).unwrap();
        let mut connection = Connection::new(stream, &config, Instant::now());
        connection.voice = Some(config.voice.as_deref().unwrap().attach().unwrap());
        let mut link = output.attach().unwrap();
        link.subscribe();
        connection.output = Some(link);
        assert!(!connection.report_problem().unwrap());
        assert!(!connection.report_output().unwrap());
        while connection.outbox.is_empty() {
            connection.send(FILLER, &[0; SIZE]).unwrap();
        }
        let queued = connection.outbox.waiting.len();
        output.fail();
        output.set_percent(20, "test");
        for _ in 0..3 {
            assert!(connection.report_problem().unwrap());
            assert!(connection.report_output().unwrap());
        }
        assert_eq!(connection.outbox.waiting.len(), queued);
        let reader = thread::spawn(move || {
            let mut received = Vec::new();
            loop {
                let frame = client.receive().unwrap();
                match frame.kind {
                    END => return received,
                    FILLER => {}
                    kind => received.push((kind, frame.payload)),
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            connection.flush().unwrap();
            let problem = connection.report_problem().unwrap();
            if !connection.report_output().unwrap() && !problem {
                break;
            }
            assert!(Instant::now() < deadline);
            connection
                .poll(Duration::from_secs(1), Wait::writable(deadline))
                .unwrap();
        }
        assert!(!connection.report_problem().unwrap());
        connection.send(END, &[]).unwrap();
        while !connection.outbox.is_empty() {
            assert!(Instant::now() < deadline);
            connection
                .poll(Duration::from_secs(1), Wait::writable(deadline))
                .unwrap();
            connection.flush().unwrap();
        }
        let key = fnv1_hash(output::PROBLEM_OBJECT_ID);
        let state = |failed| {
            let state = output::problem_state(key, failed);
            (output::PROBLEM_STATE_RESPONSE, state)
        };
        let received = reader.join().unwrap();
        let problems: Vec<_> = received
            .iter()
            .filter(|(kind, _)| *kind == output::PROBLEM_STATE_RESPONSE)
            .cloned()
            .collect();
        assert_eq!(problems, [state(false), state(true)]);
        assert_eq!(received.len(), 4);
    }
}
