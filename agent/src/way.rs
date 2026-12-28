use crate::{
    http_source::{Limits, MAX_URL_BYTES, Origin, Refusal, clean_path},
    https_source::{Fault, Site, Stream, Trust},
    proto::Message,
    session_time::Clock,
};
use std::{
    io::{self, Write},
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    os::unix::net::UnixStream,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak,
        atomic::AtomicBool,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

const CHECK_INTERVAL: Duration = Duration::from_secs(300);
const PAUSE: Duration = Duration::from_secs(600);
const LOOKUP_PATIENCE: Duration = Duration::from_secs(5);
const IDLE_SLICE: Duration = Duration::from_millis(500);
const MAX_ADDRESSES: usize = 4;
const SETTLE: Duration = Duration::from_secs(1);
const SPEECH_PATH: &str = "/api/tts_proxy/";
const MEDIA_PATH: &str = "/api/esphome/ffmpeg_proxy/";
pub const OBJECT_ID: &str = "spoken_answers";
const NAME: &str = "Spoken answers";
pub const LIST_RESPONSE: u32 = 18;
pub const STATE_RESPONSE: u32 = 27;
const DIAGNOSTIC: u64 = 2;

#[cfg(all(opendot_test_authority, not(debug_assertions)))]
compile_error!("opendot_test_authority is only for checks and cannot be in a release build");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Https,
    Connection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    NoHttps,
    Unusable,
    NotFound,
    LocalName,
    Unreachable,
    Handshake,
    Untrusted,
    WrongName,
    Expired,
    NotYetValid,
    ClockNotSet,
    NotDelivered,
}

impl Reason {
    pub fn describe(self) -> &'static str {
        match self {
            Self::NoHttps => "Home Assistant names no https address",
            Self::Unusable => "the https address Home Assistant names cannot be used",
            Self::NotFound => "its name was not found",
            Self::LocalName => "its name was not found, .local names are not looked up",
            Self::Unreachable => "it was not reachable",
            Self::Handshake => "no TLS 1.3 connection could be set up",
            Self::Untrusted => "its certificate is not trusted",
            Self::WrongName => "its certificate is for another name",
            Self::Expired => "its certificate has expired",
            Self::NotYetValid => "its certificate is not valid yet",
            Self::ClockNotSet => "the clock is not set, no time from Home Assistant",
            Self::NotDelivered => "it did not deliver an answer",
        }
    }
}

impl From<Refusal> for Reason {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Tls(Fault::NoTime | Fault::BadTime) => Self::ClockNotSet,
            Refusal::Tls(Fault::UnknownIssuer | Fault::Certificate | Fault::AuthorityDates) => {
                Self::Untrusted
            }
            Refusal::Tls(Fault::WrongName) => Self::WrongName,
            Refusal::Tls(Fault::Expired) => Self::Expired,
            Refusal::Tls(Fault::NotYetValid) => Self::NotYetValid,
            Refusal::Tls(Fault::Handshake | Fault::HandshakeTimeout) => Self::Handshake,
            Refusal::Connect | Refusal::Io => Self::Unreachable,
            _ => Self::NotDelivered,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Named {
    Nothing,
    Useless(Reason),
    Secure(Site),
}

fn named(url: &str) -> Option<Named> {
    if url.len() > MAX_URL_BYTES
        || !url.bytes().all(|b| (0x21..0x7f).contains(&b))
        || url.contains(['@', '#', '\\'])
    {
        return None;
    }
    let (secure, rest) = match url.strip_prefix("https://") {
        Some(rest) => (true, rest),
        None => (false, url.strip_prefix("http://")?),
    };
    let (authority, path) = rest.split_at(rest.find('/')?);
    if authority.is_empty() || !path.starts_with(SPEECH_PATH) || !clean_path(path) {
        return None;
    }
    if !secure {
        return Some(Named::Useless(Reason::NoHttps));
    }
    Some(
        Site::parse(&format!("https://{authority}{SPEECH_PATH}"))
            .map_or(Named::Useless(Reason::Unusable), Named::Secure),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    Pending,
    Passed,
    Refused(Reason),
}

struct State {
    forced: bool,
    pause: Duration,
    named: Named,
    generation: u64,
    check: Check,
    origins: Vec<Origin>,
    failed: Option<Reason>,
    held: Option<Instant>,
    raised: Option<Instant>,
    used: Option<Way>,
    due: bool,
    clock: Option<Arc<Clock>>,
}

impl State {
    fn new(forced: bool, pause: Duration) -> Self {
        Self {
            forced,
            pause,
            named: Named::Nothing,
            generation: 0,
            check: Check::Pending,
            origins: Vec::new(),
            failed: None,
            held: None,
            raised: None,
            used: None,
            due: false,
            clock: None,
        }
    }

    fn wanted(&self, now: Instant) -> Way {
        if self.forced {
            return Way::Https;
        }
        let held = self.held.is_some_and(|until| now < until);
        let limited =
            self.used != Some(Way::Https) && self.raised.is_some_and(|at| now < at + self.pause);
        match (&self.named, self.check) {
            (Named::Secure(_), Check::Passed) if !held && !limited => Way::Https,
            (Named::Secure(_), Check::Pending) if !held => self.used.unwrap_or(Way::Connection),
            _ => Way::Connection,
        }
    }

    fn serving(&mut self, way: Way, now: Instant) -> bool {
        let changed = self.used != Some(way);
        if changed && way == Way::Https {
            self.raised = Some(now);
        }
        self.used = Some(way);
        changed
    }

    fn learn(&mut self, url: &str) -> bool {
        let Some(named) = named(url).filter(|named| *named != self.named) else {
            return false;
        };
        self.check = match &named {
            Named::Useless(reason) => Check::Refused(*reason),
            _ => Check::Pending,
        };
        self.due = self.check == Check::Pending;
        self.named = named;
        self.generation += 1;
        self.origins.clear();
        self.failed = None;
        self.held = None;
        true
    }

    fn checked(&mut self, generation: u64, outcome: Result<Vec<Origin>, Reason>) -> bool {
        if generation != self.generation {
            return false;
        }
        let before = self.check;
        match outcome {
            Ok(origins) => {
                self.check = Check::Passed;
                self.origins = origins;
            }
            Err(reason) => {
                self.check = Check::Refused(reason);
                self.origins.clear();
            }
        }
        before != self.check
    }

    fn lost(&mut self, generation: u64, reason: Reason, now: Instant) -> bool {
        if generation != self.generation {
            return false;
        }
        self.failed = Some(reason);
        self.held = Some(now + self.pause);
        self.due = true;
        true
    }

    fn status(&self, serving: Way, now: Instant) -> String {
        let lead = match serving {
            Way::Https => "over HTTPS",
            Way::Connection => "over the encrypted connection",
        };
        let failed = self
            .failed
            .filter(|_| self.held.is_some_and(|until| now < until));
        let detail = match (failed, &self.named, self.check) {
            (Some(reason), ..) => format!("HTTPS failed: {}", reason.describe()),
            (None, Named::Nothing, _) => "no https address from Home Assistant yet".into(),
            (None, _, Check::Refused(reason)) => format!("HTTPS refused: {}", reason.describe()),
            (None, _, Check::Pending) => "HTTPS is being checked".into(),
            (None, _, Check::Passed) if serving == Way::Connection => {
                "HTTPS works, used again later".into()
            }
            (None, _, Check::Passed) => return lead.into(),
        };
        format!("{lead}; {detail}")
    }
}

#[derive(Debug, Clone)]
pub struct Watch {
    chooser: Weak<Chooser>,
    generation: u64,
    speech: bool,
}

impl Watch {
    pub fn report(&self, refusal: Refusal) {
        let answered = matches!(refusal, Refusal::Redirect | Refusal::Status(_));
        if refusal == Refusal::Cancelled || (answered && !self.speech) {
            return;
        }
        if let Some(chooser) = self.chooser.upgrade() {
            chooser.lost(self.generation, refusal.into());
        }
    }
}

type Lookup = Arc<dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync>;

type Pending = (String, u16, Receiver<io::Result<Vec<SocketAddr>>>);

struct Prober {
    trust: Arc<Trust>,
    lookup: Lookup,
    patience: Duration,
    limits: Limits,
    pending: Option<Pending>,
}

impl Prober {
    fn new(trust: Arc<Trust>) -> Self {
        Self {
            trust,
            lookup: Arc::new(|name, port| (name, port).to_socket_addrs().map(Iterator::collect)),
            patience: LOOKUP_PATIENCE,
            limits: Limits::default(),
            pending: None,
        }
    }

    fn resolve(&mut self, name: &str, port: u16) -> Result<Vec<IpAddr>, Reason> {
        let missing = if name.ends_with(".local") {
            Reason::LocalName
        } else {
            Reason::NotFound
        };
        let answer = match self.pending.take() {
            Some((pending, at, answer)) if pending == name && at == port => answer,
            _ => {
                let (send, answer) = mpsc::sync_channel(1);
                let (lookup, name) = (Arc::clone(&self.lookup), name.to_string());
                thread::Builder::new()
                    .name("lookup".into())
                    .spawn(move || {
                        let _ = send.send(lookup(&name, port));
                    })
                    .map_err(|_| missing)?;
                answer
            }
        };
        let found = match answer.recv_timeout(self.patience) {
            Ok(Ok(found)) => found,
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => return Err(missing),
            Err(RecvTimeoutError::Timeout) => {
                self.pending = Some((name.to_string(), port, answer));
                return Err(missing);
            }
        };
        let mut addresses: Vec<IpAddr> = Vec::new();
        for ip in found.iter().map(SocketAddr::ip) {
            if Site::usable(ip) && !addresses.contains(&ip) && addresses.len() < MAX_ADDRESSES {
                addresses.push(ip);
            }
        }
        if addresses.is_empty() {
            return Err(missing);
        }
        Ok(addresses)
    }

    fn check(&mut self, site: &Site, clock: &Clock) -> Option<Result<SocketAddr, Reason>> {
        let cancel = AtomicBool::new(false);
        let Ok(sample) = clock.sample(&cancel) else {
            return (!clock.is_closed()).then_some(Err(Reason::ClockNotSet));
        };
        let Some(identity) = site.identity(&self.trust) else {
            return Some(Err(Reason::Unusable));
        };
        let addresses = match site.name() {
            Some(name) => self.resolve(name, site.port()),
            None => site.literal().map(|ip| vec![ip]).ok_or(Reason::Unusable),
        };
        let addresses = match addresses {
            Ok(addresses) => addresses,
            Err(reason) => return Some(Err(reason)),
        };
        let mut refused = Reason::Unreachable;
        for ip in addresses {
            let addr = SocketAddr::new(ip, site.port());
            match Stream::open(addr, &identity, sample, self.limits, &cancel) {
                Ok(_) => return Some(Ok(addr)),
                Err(refusal) => {
                    if refused == Reason::Unreachable {
                        refused = refusal.into();
                    }
                }
            }
        }
        Some(Err(refused))
    }
}

pub struct Chooser {
    state: Mutex<State>,
    changed: Condvar,
    listeners: Mutex<Vec<Weak<UnixStream>>>,
    trust: Arc<Trust>,
    interval: Duration,
}

impl Chooser {
    fn new(forced: bool, trust: Arc<Trust>, interval: Duration, pause: Duration) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::new(forced, pause)),
            changed: Condvar::new(),
            listeners: Mutex::default(),
            trust,
            interval,
        })
    }

    pub fn start(forced: bool, trust: Arc<Trust>) -> io::Result<Arc<Self>> {
        let chooser = Self::new(
            forced,
            Arc::clone(&trust),
            interval("OPENDOT_TEST_CHECK_SECONDS", CHECK_INTERVAL),
            interval("OPENDOT_TEST_PAUSE_SECONDS", PAUSE),
        );
        let weak = Arc::downgrade(&chooser);
        let mut prober = Prober::new(trust);
        thread::Builder::new()
            .name("https-check".into())
            .spawn(move || check_until_dropped(&weak, |site, clock| prober.check(site, clock)))?;
        Ok(chooser)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn notify(&self) {
        self.changed.notify_all();
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        listeners.retain(|listener| {
            listener
                .upgrade()
                .map(|listener| {
                    let _ = (&*listener).write(&[0]);
                })
                .is_some()
        });
    }

    pub fn wanted(&self) -> Way {
        self.lock().wanted(Instant::now())
    }

    fn serving(&self, way: Way, now: Instant) {
        if !self.lock().serving(way, now) {
            return;
        }
        match way {
            Way::Https => eprintln!("voice: answers come over HTTPS"),
            Way::Connection => eprintln!("voice: answers come over the encrypted connection"),
        }
    }

    pub fn learn(&self, url: &str) {
        let refused = {
            let mut state = self.lock();
            if !state.learn(url) {
                return;
            }
            match state.check {
                Check::Refused(reason) => Some(reason),
                _ => None,
            }
        };
        match refused {
            Some(reason) => eprintln!("voice: HTTPS refused: {}", reason.describe()),
            None => eprintln!("voice: HTTPS address learned, checking it"),
        }
        self.notify();
    }

    pub fn attend(&self, clock: &Arc<Clock>) {
        let mut state = self.lock();
        if state
            .clock
            .as_ref()
            .is_some_and(|known| Arc::ptr_eq(known, clock))
        {
            return;
        }
        state.clock = Some(Arc::clone(clock));
        state.due = true;
        drop(state);
        self.changed.notify_all();
    }

    pub fn origins(&self) -> Vec<Origin> {
        self.lock().origins.clone()
    }

    fn checked(self: &Arc<Self>, generation: u64, outcome: Result<SocketAddr, Reason>) {
        let changed = {
            let mut state = self.lock();
            let outcome = outcome.and_then(|addr| match &state.named {
                Named::Secure(site) => self
                    .learned(site, addr, state.generation)
                    .ok_or(Reason::Unusable),
                _ => Err(Reason::Unusable),
            });
            state.checked(generation, outcome).then_some(state.check)
        };
        match changed {
            Some(Check::Passed) => eprintln!("voice: HTTPS passed the check"),
            Some(Check::Refused(reason)) => {
                eprintln!("voice: HTTPS refused: {}", reason.describe())
            }
            _ => return,
        }
        self.notify();
    }

    fn learned(
        self: &Arc<Self>,
        site: &Site,
        addr: SocketAddr,
        generation: u64,
    ) -> Option<Vec<Origin>> {
        let identity = site.identity(&self.trust)?;
        let origin = |prefix, speech| {
            let watch = Watch {
                chooser: Arc::downgrade(self),
                generation,
                speech,
            };
            Origin::learned(addr, site.authority(), prefix, identity.clone(), watch)
        };
        Some(vec![origin(SPEECH_PATH, true), origin(MEDIA_PATH, false)])
    }

    fn lost(&self, generation: u64, reason: Reason) {
        if !self.lock().lost(generation, reason, Instant::now()) {
            return;
        }
        eprintln!("voice: HTTPS failed: {}", reason.describe());
        self.notify();
    }

    fn next_check(&self, last: &mut Option<Instant>) -> Option<(u64, Site, Arc<Clock>)> {
        let mut state = self.lock();
        let now = Instant::now();
        let periodic = last.is_some_and(|last| now >= last + self.interval);
        let job = match (&state.named, &state.clock) {
            (Named::Secure(site), Some(clock)) if (state.due || periodic) && !clock.is_closed() => {
                Some((state.generation, site.clone(), Arc::clone(clock)))
            }
            _ => None,
        };
        if job.is_some() {
            state.due = false;
            *last = Some(now);
            return job;
        }
        let wait = last
            .map(|last| (last + self.interval).saturating_duration_since(now))
            .filter(|wait| !wait.is_zero())
            .map_or(IDLE_SLICE, |wait| wait.min(IDLE_SLICE));
        drop(
            self.changed
                .wait_timeout(state, wait)
                .unwrap_or_else(PoisonError::into_inner),
        );
        None
    }

    pub fn attach(self: &Arc<Self>, serving: Way) -> io::Result<Link> {
        let (wake, waker) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        let waker = Arc::new(waker);
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::downgrade(&waker));
        Ok(Link {
            chooser: Arc::clone(self),
            serving,
            wake,
            _waker: waker,
            subscribed: false,
            reported: None,
            idle_since: None,
        })
    }
}

fn check_until_dropped(
    chooser: &Weak<Chooser>,
    mut check: impl FnMut(&Site, &Clock) -> Option<Result<SocketAddr, Reason>>,
) {
    let mut last = None;
    while let Some(chooser) = chooser.upgrade() {
        if let Some((generation, site, clock)) = chooser.next_check(&mut last)
            && let Some(outcome) = check(&site, &clock)
        {
            chooser.checked(generation, outcome);
        }
    }
}

#[cfg(not(opendot_test_authority))]
fn interval(_: &str, usual: Duration) -> Duration {
    usual
}

#[cfg(opendot_test_authority)]
fn interval(name: &str, usual: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .map_or(usual, Duration::from_secs)
}

pub struct Link {
    pub chooser: Arc<Chooser>,
    pub serving: Way,
    pub wake: UnixStream,
    _waker: Arc<UnixStream>,
    subscribed: bool,
    reported: Option<String>,
    idle_since: Option<Instant>,
}

impl Link {
    pub fn change(&mut self, now: Instant, idle: impl FnOnce() -> bool) -> Option<bool> {
        self.chooser.serving(self.serving, now);
        if self.chooser.lock().wanted(now) == self.serving {
            self.idle_since = None;
            return None;
        }
        if !idle() {
            self.idle_since = None;
            return Some(false);
        }
        let since = *self.idle_since.get_or_insert(now);
        Some(now.saturating_duration_since(since) >= SETTLE)
    }

    pub fn entity(key: u32) -> Vec<u8> {
        Message::default()
            .string(1, OBJECT_ID)
            .fixed32(2, key)
            .string(3, NAME)
            .uint(7, DIAGNOSTIC)
            .into_bytes()
    }

    pub fn subscribe(&mut self) {
        self.subscribed = true;
        self.reported = None;
    }

    pub fn pending(&self) -> Option<String> {
        let status = self.chooser.lock().status(self.serving, Instant::now());
        (self.subscribed && self.reported.as_ref() != Some(&status)).then_some(status)
    }

    pub fn state(key: u32, status: &str) -> Vec<u8> {
        Message::default()
            .fixed32(1, key)
            .string(2, status)
            .into_bytes()
    }

    pub fn reported(&mut self, status: String) {
        self.reported = Some(status);
    }
}

#[cfg(all(
    test,
    any(feature = "simulated-output", not(feature = "speaker-output"))
))]
mod tests {
    use super::*;
    use crate::{
        api::{
            HELLO_REQUEST, HELLO_RESPONSE,
            tests::{KEY, NoiseClient, noise_config, start},
        },
        http_source::fetch,
        https_source::tests::{
            AROUND_NOW, CA, Home, LOCAL, NAME as HOME, PAST, address_leaf, leaf, usual_trust,
        },
        output::{Activity, Order, Output},
        proto::{Fields, Value},
        session_time::tests::{NOW, answering},
        speech::{Completion, Speaker},
        voice::{
            Voice,
            tests::{subscribe, sync},
        },
    };
    use std::{io::Read, net::TcpListener, sync::atomic::AtomicUsize, sync::atomic::Ordering};

    const FIRST: &str = "https://ha.example:8123/api/tts_proxy/first.flac?token=secret";
    const OTHER: &str = "https://other.example/api/tts_proxy/other.flac";
    const PLAIN: &str = "http://192.0.2.7:8123/api/tts_proxy/plain.flac";
    const ELSEWHERE: &str = "https://ha.example:8123/api/states";

    fn chooser(forced: bool) -> Arc<Chooser> {
        Chooser::new(forced, usual_trust(), CHECK_INTERVAL, PAUSE)
    }

    fn passes(state: &mut State) {
        let generation = state.generation;
        state.checked(generation, Ok(Vec::new()));
    }

    fn fails(state: &mut State, reason: Reason) {
        let generation = state.generation;
        state.checked(generation, Err(reason));
    }

    #[test]
    fn only_the_speech_proxy_teaches_an_address() {
        for (url, authority) in [
            (FIRST, "ha.example:8123"),
            (OTHER, "other.example"),
            ("https://192.0.2.7:8123/api/tts_proxy/a", "192.0.2.7:8123"),
            ("https://[2001:db8::7]/api/tts_proxy/a", "[2001:db8::7]"),
        ] {
            let Some(Named::Secure(site)) = named(url) else {
                panic!("{url}");
            };
            assert_eq!(
                (site.authority(), site.prefix()),
                (authority, "/api/tts_proxy/")
            );
        }
        assert_eq!(named(PLAIN), Some(Named::Useless(Reason::NoHttps)));
        for url in [
            "https://ha.example:443/api/tts_proxy/a",
            "https://HA.example/api/tts_proxy/a",
            "https://127.0.0.01/api/tts_proxy/a",
        ] {
            assert_eq!(named(url), Some(Named::Useless(Reason::Unusable)), "{url}");
        }
        for url in [
            ELSEWHERE,
            "https://ha.example/api/esphome/ffmpeg_proxy/a",
            "https://ha.example/local/a.flac",
            "https://ha.example/api/tts_proxy/../states",
            "https://ha.example/api/tts_proxy/%2e%2e/states",
            "https://user@ha.example/api/tts_proxy/a",
            "https://ha.example#/api/tts_proxy/a",
            "https://ha.example\\@other/api/tts_proxy/a",
            "https:///api/tts_proxy/a",
            "https://ha.example",
            "ftp://ha.example/api/tts_proxy/a",
            "/api/tts_proxy/a",
            "",
        ] {
            assert_eq!(named(url), None, "{url}");
        }
    }

    #[test]
    fn the_way_is_https_only_after_a_passed_check_and_not_after_a_lost_answer() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut state = State::new(false, PAUSE);
        assert_eq!(state.wanted(at(0)), Way::Connection);
        state.serving(Way::Connection, at(0));
        assert!(state.learn(FIRST));
        assert!(!state.learn(FIRST));
        assert!(!state.learn(ELSEWHERE));
        assert_eq!(state.wanted(at(1)), Way::Connection);
        passes(&mut state);
        assert_eq!(state.wanted(at(2)), Way::Https);
        assert!(state.serving(Way::Https, at(3)));
        let generation = state.generation;
        assert!(state.lost(generation, Reason::Unreachable, at(10)));
        assert_eq!(state.wanted(at(10)), Way::Connection);
        passes(&mut state);
        assert_eq!(state.wanted(at(11)), Way::Connection);
        state.serving(Way::Connection, at(12));
        assert_eq!(state.wanted(at(609)), Way::Connection);
        assert_eq!(state.wanted(at(610)), Way::Https);
    }

    #[test]
    fn https_is_taken_again_at_most_every_ten_minutes() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut state = State::new(false, PAUSE);
        state.learn(FIRST);
        passes(&mut state);
        state.serving(Way::Https, at(0));
        fails(&mut state, Reason::Unreachable);
        assert_eq!(state.wanted(at(1)), Way::Connection);
        state.serving(Way::Connection, at(2));
        passes(&mut state);
        assert_eq!(state.wanted(at(599)), Way::Connection);
        assert_eq!(state.wanted(at(600)), Way::Https);
    }

    #[test]
    fn another_address_keeps_the_way_until_it_is_checked() {
        let now = Instant::now();
        let mut state = State::new(false, PAUSE);
        state.learn(FIRST);
        passes(&mut state);
        state.serving(Way::Https, now);
        let old = state.generation;
        assert!(state.learn(OTHER));
        assert_eq!(state.wanted(now), Way::Https);
        assert!(!state.checked(old, Err(Reason::Expired)));
        assert!(!state.lost(old, Reason::Expired, now));
        assert_eq!(state.wanted(now), Way::Https);
        fails(&mut state, Reason::WrongName);
        assert_eq!(state.wanted(now), Way::Connection);
        assert!(state.learn(PLAIN));
        assert_eq!(state.wanted(now), Way::Connection);
        assert!(!state.due);
    }

    #[test]
    fn a_fixed_https_never_takes_the_connection() {
        let now = Instant::now();
        let mut state = State::new(true, PAUSE);
        assert_eq!(state.wanted(now), Way::Https);
        state.learn(PLAIN);
        assert_eq!(state.wanted(now), Way::Https);
        state.learn(FIRST);
        fails(&mut state, Reason::Untrusted);
        assert_eq!(state.wanted(now), Way::Https);
    }

    #[test]
    fn the_sensor_says_the_way_and_why_and_no_address() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut state = State::new(false, PAUSE);
        let mut seen = Vec::new();
        let connection = |state: &State| state.status(Way::Connection, at(1));
        assert_eq!(
            connection(&state),
            "over the encrypted connection; no https address from Home Assistant yet"
        );
        state.learn(PLAIN);
        assert_eq!(
            connection(&state),
            "over the encrypted connection; HTTPS refused: Home Assistant names no https address"
        );
        state.learn(FIRST);
        assert_eq!(
            connection(&state),
            "over the encrypted connection; HTTPS is being checked"
        );
        for reason in [
            Reason::NotFound,
            Reason::LocalName,
            Reason::Unreachable,
            Reason::Untrusted,
            Reason::WrongName,
            Reason::Expired,
            Reason::ClockNotSet,
        ] {
            fails(&mut state, reason);
            let text = connection(&state);
            assert!(text.ends_with(reason.describe()), "{text}");
            seen.push(text);
        }
        passes(&mut state);
        assert_eq!(
            connection(&state),
            "over the encrypted connection; HTTPS works, used again later"
        );
        assert_eq!(state.status(Way::Https, at(1)), "over HTTPS");
        let generation = state.generation;
        state.lost(generation, Reason::NotDelivered, at(1));
        seen.push(connection(&state));
        assert_eq!(
            seen.last().unwrap(),
            "over the encrypted connection; HTTPS failed: it did not deliver an answer"
        );
        for text in seen {
            assert!(
                !["ha.example", "8123", "token", "secret", "://"]
                    .iter()
                    .any(|part| text.contains(part)),
                "{text}"
            );
        }
    }

    #[test]
    fn a_change_waits_for_a_second_of_quiet() {
        let chooser = chooser(false);
        let mut link = chooser.attach(Way::Connection).unwrap();
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        assert_eq!(link.change(at(0), || true), None);
        chooser.lock().learn(FIRST);
        passes(&mut chooser.lock());
        assert_eq!(link.change(at(10), || false), Some(false));
        assert_eq!(link.change(at(20), || true), Some(false));
        assert_eq!(link.change(at(900), || false), Some(false));
        assert_eq!(link.change(at(1100), || true), Some(false));
        assert_eq!(link.change(at(2099), || true), Some(false));
        assert_eq!(link.change(at(2100), || true), Some(true));
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % limit
        }
    }

    #[test]
    fn random_sequences_keep_the_invariants() {
        let addr: SocketAddr = "192.0.2.7:8123".parse().unwrap();
        let reasons = [
            Reason::Unreachable,
            Reason::Untrusted,
            Reason::ClockNotSet,
            Reason::NotDelivered,
        ];
        let (mut changes, mut to_https) = (0, 0);
        for seed in 1..=400_u64 {
            let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let chooser = chooser(false);
            let mut now = Instant::now();
            let mut busy = [false; 4];
            let mut quiet_since = Some(now);
            let mut raised: Option<Instant> = None;
            let mut link = chooser.attach(Way::Connection).unwrap();
            for step in 0..600 {
                match random.below(12) {
                    0 => {
                        let url = [FIRST, OTHER, PLAIN][random.below(3) as usize];
                        chooser.lock().learn(url);
                    }
                    1 => {
                        let before = chooser.lock().generation;
                        assert!(!chooser.lock().learn(ELSEWHERE));
                        assert_eq!(chooser.lock().generation, before);
                    }
                    2 => {
                        let generation = chooser.lock().generation;
                        let stale = u64::from(random.below(5) == 0);
                        chooser.checked(generation.wrapping_sub(stale), Ok(addr));
                    }
                    3 => {
                        let generation = chooser.lock().generation;
                        let reason = reasons[random.below(4) as usize];
                        chooser.checked(generation, Err(reason));
                    }
                    4 => {
                        let generation = chooser.lock().generation;
                        chooser.lock().lost(generation, Reason::Unreachable, now);
                    }
                    5 => busy[random.below(4) as usize] = true,
                    6 | 7 => busy[random.below(4) as usize] = false,
                    8 => {
                        let way = chooser.lock().wanted(now);
                        link = chooser.attach(way).unwrap();
                    }
                    9 => now += Duration::from_secs(random.below(700)),
                    _ => now += Duration::from_millis(random.below(900)),
                }
                let idle = !busy.contains(&true);
                quiet_since = idle.then(|| quiet_since.unwrap_or(now));
                let served = link.serving;
                let change = link.change(now, || idle);
                let context = format!("seed {seed} step {step}");
                let status = chooser.lock().status(served, now);
                assert_eq!(
                    status.starts_with("over HTTPS"),
                    served == Way::Https,
                    "{context}"
                );
                assert!(
                    chooser.origins().iter().all(|origin| origin.secured()),
                    "{context}"
                );
                if change != Some(true) {
                    continue;
                }
                assert!(idle, "{context}");
                assert!(
                    quiet_since.is_some_and(|since| now >= since + SETTLE),
                    "{context}"
                );
                let way = chooser.lock().wanted(now);
                assert_ne!(way, served, "{context}");
                changes += 1;
                if way == Way::Https {
                    to_https += 1;
                    assert!(raised.is_none_or(|at| now >= at + PAUSE), "{context}");
                    raised = Some(now);
                    assert_eq!(chooser.lock().check, Check::Passed, "{context}");
                }
                link = chooser.attach(way).unwrap();
                link.change(now, || false);
            }
        }
        assert!(changes > 300 && to_https > 150, "{changes} {to_https}");
    }

    #[test]
    fn checks_run_at_once_and_again_after_the_interval() {
        let chooser = Chooser::new(false, usual_trust(), Duration::from_millis(300), PAUSE);
        let done = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&done);
        let weak = Arc::downgrade(&chooser);
        let worker = thread::spawn(move || {
            check_until_dropped(&weak, |_, _| {
                count.fetch_add(1, Ordering::SeqCst);
                Some(Err(Reason::Unreachable))
            });
        });
        let reaches = |wanted| {
            let until = Instant::now() + Duration::from_secs(5);
            while done.load(Ordering::SeqCst) < wanted && Instant::now() < until {
                thread::sleep(Duration::from_millis(5));
            }
            done.load(Ordering::SeqCst) >= wanted
        };
        chooser.learn(FIRST);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(done.load(Ordering::SeqCst), 0);
        let clock = answering(NOW);
        chooser.attend(&clock);
        assert!(reaches(1));
        assert!(reaches(3));
        let another = answering(NOW);
        let before = done.load(Ordering::SeqCst);
        chooser.attend(&another);
        assert!(reaches(before + 1));
        drop(chooser);
        worker.join().unwrap();
    }

    fn prober(found: Vec<SocketAddr>) -> (Prober, Arc<AtomicUsize>) {
        let lookups = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&lookups);
        let mut prober = Prober::new(usual_trust());
        prober.lookup = Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(found.clone())
        });
        (prober, lookups)
    }

    const DEVICE_INFO_REQUEST: u16 = 9;
    const DEVICE_INFO_RESPONSE: u32 = 10;

    struct Unused;

    impl Speaker for Unused {
        fn speak(&self, _: &[&str], _: Order, _: Completion) -> Result<u64, String> {
            Err("not used".into())
        }
        fn hush(&self, _: u64) {}
        fn interrupt(&self) {}
        fn generation(&self) -> u64 {
            0
        }
        fn playing(&self) -> bool {
            false
        }
        fn quiet(&self) -> bool {
            true
        }
    }

    fn satellite(addr: SocketAddr) -> (NoiseClient, bool) {
        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        client.send(HELLO_REQUEST as u16, &[]);
        client.expect(HELLO_RESPONSE);
        subscribe(&mut client, 4);
        client.send(DEVICE_INFO_REQUEST, &[]);
        let info = client.expect(DEVICE_INFO_RESPONSE);
        let speaker = Fields::new(&info)
            .any(|field| matches!(field, Ok((17, Value::Varint(flags))) if flags & 2 != 0));
        (client, speaker)
    }

    #[test]
    fn the_connection_closes_for_another_way_only_when_the_media_player_is_idle() {
        let voice = Arc::new(Voice::synthetic());
        assert!(voice.set_speaker(Arc::new(Unused)));
        let chooser = chooser(false);
        assert!(voice.set_chooser(Arc::clone(&chooser)));
        let output = Arc::new(Output::default());
        let mut config = noise_config();
        config.enable_voice(Arc::clone(&voice)).unwrap();
        config.output = Some(Arc::clone(&output));
        let addr = start(config);

        let (mut client, speaker) = satellite(addr);
        assert!(speaker);
        output.set_activity(Activity::Playing);
        chooser.learn(FIRST);
        let generation = chooser.lock().generation;
        chooser.checked(generation, Ok(SocketAddr::from(([192, 0, 2, 7], 8123))));
        assert_eq!(chooser.wanted(), Way::Https);
        thread::sleep(SETTLE + Duration::from_millis(700));
        sync(&mut client);

        output.set_activity(Activity::Idle);
        let idle = Instant::now();
        assert!(client.receive().is_none());
        assert!(idle.elapsed() >= SETTLE - Duration::from_millis(300));

        let (_client, speaker) = satellite(addr);
        assert!(!speaker);
    }

    #[test]
    fn a_name_lookup_never_waits_longer_than_its_limit() {
        let mut prober = Prober::new(usual_trust());
        let lookups = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&lookups);
        let (answer, answered) = mpsc::channel::<()>();
        let answered = Mutex::new(answered);
        prober.patience = Duration::from_millis(50);
        prober.lookup = Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            let _ = answered.lock().unwrap().recv();
            Ok(vec!["192.0.2.7:8123".parse().unwrap()])
        });
        for _ in 0..3 {
            assert_eq!(prober.resolve(HOME, 8123), Err(Reason::NotFound));
        }
        assert_eq!(lookups.load(Ordering::SeqCst), 1);
        answer.send(()).unwrap();
        prober.patience = Duration::from_secs(60);
        assert_eq!(
            prober.resolve(HOME, 8123),
            Ok(vec!["192.0.2.7".parse().unwrap()])
        );
    }

    #[test]
    fn a_name_that_is_not_found_says_so() {
        let (mut none, _) = prober(vec!["0.0.0.0:1".parse().unwrap()]);
        assert_eq!(none.resolve(HOME, 1), Err(Reason::NotFound));
        assert_eq!(none.resolve("ha.local", 1), Err(Reason::LocalName));
    }

    fn probe(prober: &mut Prober, port: u16, clock: &Clock) -> Option<Result<SocketAddr, Reason>> {
        let site = Site::parse(&format!("https://{HOME}:{port}/api/tts_proxy/")).unwrap();
        prober.check(&site, clock)
    }

    #[test]
    fn the_check_is_a_whole_handshake_and_sends_no_request() {
        let named = leaf(CA, AROUND_NOW, (0x82, HOME.as_bytes()));
        let home = Home::serving(named, |_, _| true);
        let (mut good, lookups) = prober(vec![home.addr]);
        let clock = answering(NOW);
        assert_eq!(
            probe(&mut good, home.addr.port(), &clock),
            Some(Ok(home.addr))
        );
        assert_eq!(lookups.load(Ordering::SeqCst), 1);
        assert!(home.requests().is_empty());
        assert_eq!(home.connections(), 1);

        for (certificate, reason) in [
            (leaf(CA, AROUND_NOW, (0x87, LOCAL)), Reason::WrongName),
            (leaf(CA, PAST, (0x82, HOME.as_bytes())), Reason::Expired),
            (
                leaf(("Another CA", 2), AROUND_NOW, (0x82, HOME.as_bytes())),
                Reason::Untrusted,
            ),
        ] {
            let home = Home::serving(certificate, |_, _| true);
            let (mut bad, _) = prober(vec![home.addr]);
            assert_eq!(probe(&mut bad, home.addr.port(), &clock), Some(Err(reason)));
            assert!(home.requests().is_empty());
        }
    }

    #[test]
    fn a_dead_port_a_silent_one_and_a_missing_time_are_told_apart() {
        let clock = answering(NOW);
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let (mut dead, _) = prober(vec![closed]);
        assert_eq!(
            probe(&mut dead, closed.port(), &clock),
            Some(Err(Reason::Unreachable))
        );
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = silent.local_addr().unwrap();
        let (mut mute, _) = prober(vec![addr]);
        mute.limits.handshake = Duration::from_millis(300);
        assert_eq!(
            probe(&mut mute, addr.port(), &clock),
            Some(Err(Reason::Handshake))
        );
        let (unanswered, _wake) = Clock::pair(Duration::from_millis(50)).unwrap();
        let (mut waiting, lookups) = prober(vec![addr]);
        assert_eq!(
            probe(&mut waiting, addr.port(), &unanswered),
            Some(Err(Reason::ClockNotSet))
        );
        assert_eq!(lookups.load(Ordering::SeqCst), 0);
        unanswered.close();
        assert_eq!(probe(&mut waiting, addr.port(), &unanswered), None);
    }

    #[test]
    fn a_lost_answer_is_reported_only_for_what_https_broke() {
        let home = Home::serving(address_leaf(AROUND_NOW), |tls, head| {
            let text = if head.contains("cut") {
                "HTTP/1.1 200 OK\r\nContent-Length: 40\r\n\r\nRIFF"
            } else if head.contains("good") {
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nRIFF"
            } else {
                "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n"
            };
            io::Write::write_all(tls, text.as_bytes()).is_ok() && !head.contains("cut")
        });
        for (origin, file, lost) in [
            (0, "good", false),
            (0, "broken", true),
            (1, "broken", false),
            (0, "cut", true),
            (1, "cut", true),
        ] {
            let chooser = chooser(false);
            let base = format!("https://{}", home.addr);
            chooser.learn(&format!("{base}{SPEECH_PATH}a"));
            let generation = chooser.lock().generation;
            chooser.checked(generation, Ok(home.addr));
            assert_eq!(chooser.wanted(), Way::Https);
            let path = [SPEECH_PATH, MEDIA_PATH][origin];
            let order = Order {
                clock: Some(answering(NOW)),
                ..Order::now()
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let read = fetch(
                &chooser.origins()[origin],
                &format!("{path}{file}"),
                crate::http_source::tests::quick(),
                cancel,
                &order,
            )
            .and_then(|mut body| {
                body.read_to_end(&mut Vec::new())
                    .map_err(|e| Refusal::from_io(&e))
            });
            assert_eq!(read.is_ok(), file == "good", "{origin} {file}");
            assert_eq!(chooser.wanted() == Way::Connection, lost, "{origin} {file}");
        }
    }
}
