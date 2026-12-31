use crate::{
    http_source::{Limits, MAX_URL_BYTES, Origin, Refusal, clean_path, under},
    https_source::{Fault, Site, Stream, Trust},
    output::Notice,
    proto::Message,
    session_time::Clock,
};
use std::{
    io::{self, Write},
    mem,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    os::unix::net::UnixStream,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

const CHECK_INTERVAL: Duration = Duration::from_secs(300);
const PAUSE: Duration = Duration::from_secs(600);
const LONGEST_PAUSE: Duration = Duration::from_secs(24 * 3600);
pub const HOLD: Duration = Duration::from_secs(8);
const HOLD_SLICE: Duration = Duration::from_millis(20);
const LOOKUP_PATIENCE: Duration = Duration::from_secs(5);
const IDLE_SLICE: Duration = Duration::from_millis(500);
const MAX_ADDRESSES: usize = 4;
const SETTLE: Duration = Duration::from_secs(1);
const SPEECH_PATH: &str = "/api/tts_proxy/";
const MEDIA_PATH: &str = "/api/esphome/ffmpeg_proxy/";
const PROXY_PATHS: [&str; 2] = [SPEECH_PATH, MEDIA_PATH];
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
            Self::Handshake => "no secure connection could be set up",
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
    named_under(url, &[SPEECH_PATH])
}

pub fn proxy_path(path: &str) -> bool {
    PROXY_PATHS.iter().any(|proxy| path.starts_with(proxy))
}

pub fn proxied(url: &str) -> bool {
    url.starts_with("https://") && named_under(url, &PROXY_PATHS).is_some()
}

fn named_under(url: &str, paths: &[&str]) -> Option<Named> {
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
    let proxy = paths.iter().any(|proxy| path.starts_with(proxy));
    if authority.is_empty() || !proxy || !clean_path(path) {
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
    failures: u32,
    unproven: bool,
    raised: Option<Instant>,
    used: Option<Way>,
    due: bool,
    clock: Option<Arc<Clock>>,
    attended: bool,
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
            failures: 0,
            unproven: false,
            raised: None,
            used: None,
            due: false,
            clock: None,
            attended: false,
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
        if way == Way::Connection && matches!(self.check, Check::Refused(_)) {
            self.origins.clear();
        }
        changed
    }

    fn learn(&mut self, url: &str) -> bool {
        named(url).is_some_and(|named| self.adopt(named))
    }

    fn hint(&mut self, url: &str) -> bool {
        let open = match self.check {
            Check::Refused(Reason::NoHttps) | Check::Passed => false,
            Check::Refused(_) => self.origins.is_empty(),
            Check::Pending => self.named == Named::Nothing,
        };
        match named_under(url, &PROXY_PATHS) {
            Some(named @ Named::Secure(_)) if open => self.adopt(named),
            _ => false,
        }
    }

    fn adopt(&mut self, named: Named) -> bool {
        if named == self.named {
            return false;
        }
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
        self.failures = 0;
        self.unproven = false;
        true
    }

    fn forget_plain(&mut self) -> bool {
        if self.check != Check::Refused(Reason::NoHttps) {
            return false;
        }
        self.named = Named::Nothing;
        self.check = Check::Pending;
        self.generation += 1;
        true
    }

    fn awaits(&self, url: &str) -> bool {
        match (&self.named, self.check) {
            (Named::Secure(site), Check::Pending) => PROXY_PATHS
                .iter()
                .any(|proxy| under(url, "https://", site.authority(), proxy).is_some()),
            _ => false,
        }
    }

    fn open_clock(&self) -> Option<&Arc<Clock>> {
        self.clock
            .as_ref()
            .filter(|clock| self.attended && !clock.is_closed())
    }

    fn delivered(&mut self, generation: u64, speech: bool) {
        if generation != self.generation || (self.unproven && !speech) {
            return;
        }
        self.unproven = false;
        self.failures = 0;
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
                if self.used != Some(Way::Https) {
                    self.origins.clear();
                }
            }
        }
        before != self.check
    }

    fn lost(&mut self, generation: u64, reason: Reason, now: Instant) -> bool {
        if generation != self.generation {
            return false;
        }
        self.failed = Some(reason);
        self.unproven |= reason == Reason::NotDelivered;
        self.due = true;
        if self.held.is_none_or(|until| now >= until) {
            let pause = self
                .pause
                .saturating_mul(2u32.saturating_pow(self.failures));
            self.held = Some(now + pause.min(LONGEST_PAUSE.max(self.pause)));
            self.failures = self.failures.saturating_add(1);
        }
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
        let refused = self.named != Named::Nothing && matches!(self.check, Check::Refused(_));
        let still = match serving {
            Way::Connection if failed.is_some() || refused => "; answers still work",
            _ => "",
        };
        let detail = match (failed, &self.named, self.check) {
            (Some(reason), ..) => format!("HTTPS failed: {}", reason.describe()),
            (None, Named::Nothing, _) => "no https address from Home Assistant yet".into(),
            (None, _, Check::Refused(reason)) => format!("HTTPS refused: {}", reason.describe()),
            (None, _, Check::Pending) => "HTTPS is being checked".into(),
            (None, _, Check::Passed) if serving == Way::Connection => {
                "HTTPS works, used soon".into()
            }
            (None, _, Check::Passed) => return lead.into(),
        };
        format!("{lead}; {detail}{still}")
    }
}

#[derive(Debug, Clone)]
pub struct Watch {
    chooser: Weak<Chooser>,
    generation: u64,
    speech: bool,
}

impl Watch {
    pub fn report(&self, refusal: Refusal, reading: bool) {
        let counts = match refusal {
            Refusal::Cancelled | Refusal::NotApproved | Refusal::Disconnected => false,
            Refusal::Connect | Refusal::Tls(_) => true,
            Refusal::Io => self.speech || !reading,
            Refusal::ResponseTimeout | Refusal::Stalled | Refusal::Status(500) => false,
            Refusal::BadResponse | Refusal::Redirect | Refusal::Status(_) => self.speech,
        };
        let reason = match refusal {
            Refusal::Io if self.speech => Reason::NotDelivered,
            _ => refusal.into(),
        };
        if counts && let Some(chooser) = self.chooser.upgrade() {
            chooser.lost(self.generation, reason);
        }
    }

    pub fn delivered(&self) {
        if let Some(chooser) = self.chooser.upgrade() {
            chooser.lock().delivered(self.generation, self.speech);
        }
    }

    pub fn clock(&self) -> Option<Arc<Clock>> {
        self.chooser.upgrade()?.lock().open_clock().cloned()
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

    pub fn hint(&self, url: &str) {
        if !self.lock().hint(url) {
            return;
        }
        eprintln!("voice: HTTPS address learned, checking it");
        self.notify();
    }

    pub fn awaits(&self, url: &str) -> bool {
        self.lock().awaits(url)
    }

    pub fn missing(&self, url: &str) -> Option<Notice> {
        let state = self.lock();
        if state.awaits(url) {
            Some(Notice::Checking)
        } else {
            state.origins.is_empty().then_some(Notice::NoHttps)
        }
    }

    pub fn settled(
        &self,
        url: &str,
        cancel: &AtomicBool,
        until: Instant,
    ) -> Option<(Origin, String)> {
        let mut state = self.lock();
        while state.awaits(url) {
            let left = until.saturating_duration_since(Instant::now());
            let over = left.is_zero() || state.open_clock().is_none();
            if over || cancel.load(Ordering::SeqCst) {
                break;
            }
            state = self
                .changed
                .wait_timeout(state, left.min(HOLD_SLICE))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        state
            .origins
            .iter()
            .find_map(|origin| Some((origin.clone(), origin.admit(url).ok()?.to_string())))
    }

    pub fn attend(&self, clock: &Arc<Clock>) {
        let mut state = self.lock();
        let attended = mem::replace(&mut state.attended, true);
        if state
            .clock
            .as_ref()
            .is_some_and(|known| Arc::ptr_eq(known, clock))
        {
            if !attended {
                self.changed.notify_all();
            }
            return;
        }
        state.clock = Some(Arc::clone(clock));
        state.due = true;
        let forgot = state.forget_plain();
        drop(state);
        if forgot {
            self.notify();
        } else {
            self.changed.notify_all();
        }
    }

    pub fn leave(&self) {
        self.lock().attended = false;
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
        let job = match (&state.named, state.open_clock()) {
            (Named::Secure(site), Some(clock)) if state.due || periodic => {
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
        let mut listeners = self
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        listeners.retain(|listener| listener.strong_count() > 0);
        listeners.push(Arc::downgrade(&waker));
        drop(listeners);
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
impl Chooser {
    pub(crate) fn unchecked(url: &str) -> Arc<Self> {
        let trust = crate::https_source::tests::usual_trust();
        let chooser = Self::new(false, trust, CHECK_INTERVAL, PAUSE);
        chooser.attend(&crate::session_time::tests::answering(
            crate::session_time::tests::NOW,
        ));
        chooser.learn(url);
        chooser
    }

    pub(crate) fn fail(&self, reason: Reason) {
        let generation = self.lock().generation;
        self.lost(generation, reason);
    }

    pub(crate) fn failures(&self) -> u32 {
        self.lock().failures
    }

    pub(crate) fn finish_check(self: &Arc<Self>, addr: Option<SocketAddr>) {
        let generation = self.lock().generation;
        self.checked(generation, addr.ok_or(Reason::Untrusted));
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
            HELLO_REQUEST, HELLO_RESPONSE, fnv1_hash,
            tests::{KEY, NoiseClient, noise_config, start},
        },
        http_source::fetch,
        https_source::tests::{
            AROUND_NOW, CA, Home, LOCAL, NAME as HOME, PAST, address_leaf, leaf, usual_trust,
        },
        output::{Activity, Order, Output, Playback, Transport},
        proto::{Fields, Value},
        session_time::tests::{NOW, answering},
        speech::{Completion, Speaker},
        voice::{
            ANNOUNCE_REQUEST, Mute, RESPONSE_FINISHED, Refused, SUBSCRIBE_REQUEST, Voice,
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
            "over the encrypted connection; HTTPS refused: Home Assistant names no https address; answers still work"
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
            let end = format!("{}; answers still work", reason.describe());
            assert!(text.ends_with(&end), "{text}");
            assert!(text.len() < 256, "{text}");
            seen.push(text);
        }
        passes(&mut state);
        assert_eq!(
            connection(&state),
            "over the encrypted connection; HTTPS works, used soon"
        );
        assert_eq!(state.status(Way::Https, at(1)), "over HTTPS");
        let generation = state.generation;
        state.lost(generation, Reason::NotDelivered, at(1));
        seen.push(connection(&state));
        assert_eq!(
            seen.last().unwrap(),
            "over the encrypted connection; HTTPS failed: it did not deliver an answer; answers still work"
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
                assert_eq!(
                    status.ends_with("; answers still work"),
                    served == Way::Connection
                        && (status.contains("HTTPS failed") || status.contains("HTTPS refused")),
                    "{context} {status}"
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

    impl Playback for Unused {
        fn announce(&self, _: &str, _: Order) -> Result<(), String> {
            Ok(())
        }
        fn play(&self, _: &str, _: Order) -> Result<(), String> {
            Ok(())
        }
        fn enqueue(&self, _: &str, _: Order) -> Result<(), String> {
            Ok(())
        }
        fn transport(&self, _: Transport) {}
        fn stop(&self) {}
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
        output.set_activity(Activity::Paused);
        thread::sleep(SETTLE + Duration::from_millis(700));
        sync(&mut client);

        output.set_activity(Activity::Idle);
        let idle = Instant::now();
        assert!(client.receive().is_none());
        assert!(idle.elapsed() >= SETTLE - Duration::from_millis(300));

        let (_client, speaker) = satellite(addr);
        assert!(!speaker);
    }

    fn served() -> (Arc<Voice>, Arc<Chooser>, Arc<Output>, SocketAddr) {
        let voice = Arc::new(Voice::synthetic());
        assert!(voice.set_speaker(Arc::new(Unused)));
        let chooser = chooser(false);
        assert!(voice.set_chooser(Arc::clone(&chooser)));
        let output = Arc::new(Output::default());
        let mut config = noise_config();
        config.enable_voice(Arc::clone(&voice)).unwrap();
        config.output = Some(Arc::clone(&output));
        config.player = Some(Arc::new(Unused));
        let addr = start(config);
        (voice, chooser, output, addr)
    }

    #[test]
    fn leaving_https_does_not_wait_for_paused_media_and_frees_the_voice_first() {
        let (voice, chooser, output, addr) = served();
        chooser.learn(FIRST);
        let generation = chooser.lock().generation;
        chooser.checked(generation, Ok(SocketAddr::from(([192, 0, 2, 7], 8123))));
        let (mut client, speaker) = satellite(addr);
        assert!(!speaker);
        sync(&mut client);
        output.set_activity(Activity::Playing);
        chooser.lost(generation, Reason::Unreachable);
        assert_eq!(chooser.wanted(), Way::Connection);
        thread::sleep(SETTLE + Duration::from_millis(700));
        sync(&mut client);
        assert!(voice.status().subscribed);
        let clock = chooser.lock().open_clock().cloned().unwrap();

        voice.set_mute(Mute::Off);
        output.set_activity(Activity::Paused);
        assert!(client.receive().is_none());
        assert!(!voice.status().subscribed);
        assert!(clock.is_closed());
        assert!(matches!(voice.start(20), Err(Refused::NoClient)));
        assert_eq!(output.activity(), Activity::Paused);
        let (_client, speaker) = satellite(addr);
        assert!(speaker);
    }

    #[test]
    fn only_the_satellite_teaches_an_address_by_what_it_plays() {
        const COMMANDED: &str = "https://ha.example:8123/api/esphome/ffmpeg_proxy/a/b.wav";
        const ANNOUNCED: &str = "https://other.example/api/esphome/ffmpeg_proxy/c/d.wav";
        let command = |url: &str| {
            Message::default()
                .fixed32(1, fnv1_hash(crate::output::OBJECT_ID))
                .bool(6, true)
                .string(7, url)
                .into_bytes()
        };
        for announced in [false, true] {
            let (_voice, chooser, _output, addr) = served();
            let url = if announced { ANNOUNCED } else { COMMANDED };
            let (kind, payload) = if announced {
                let message = Message::default().string(1, url).into_bytes();
                (ANNOUNCE_REQUEST, message)
            } else {
                (crate::output::COMMAND_REQUEST, command(url))
            };
            let mut stranger = NoiseClient::connect(addr);
            stranger.handshake(KEY).unwrap();
            stranger.send(HELLO_REQUEST as u16, &[]);
            stranger.expect(HELLO_RESPONSE);
            let (mut client, _) = satellite(addr);
            let play = |client: &mut NoiseClient| {
                client.send(kind as u16, &payload);
                if announced {
                    client.expect(RESPONSE_FINISHED);
                }
                sync(client);
            };
            play(&mut stranger);
            assert!(chooser.lock().named == Named::Nothing, "{announced}");
            play(&mut client);
            let taught = named_under(url, &PROXY_PATHS).unwrap();
            assert!(chooser.lock().named == taught, "{announced}");
        }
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
            } else if head.contains("error") {
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n"
            } else {
                "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n"
            };
            io::Write::write_all(tls, text.as_bytes()).is_ok() && !head.contains("cut")
        });
        for (origin, file, lost) in [
            (0, "good", false),
            (0, "broken", true),
            (0, "error", false),
            (1, "broken", false),
            (1, "error", false),
            (0, "cut", true),
            (1, "cut", false),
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

    #[test]
    fn only_faults_of_the_way_count() {
        let chooser = chooser(false);
        chooser.learn(FIRST);
        for (refusal, reading, speech, media) in [
            (Refusal::Cancelled, false, false, false),
            (Refusal::NotApproved, false, false, false),
            (Refusal::Disconnected, false, false, false),
            (Refusal::Connect, false, true, true),
            (Refusal::Tls(Fault::Expired), false, true, true),
            (Refusal::Tls(Fault::Handshake), true, true, true),
            (Refusal::Io, false, true, true),
            (Refusal::Io, true, true, false),
            (Refusal::ResponseTimeout, false, false, false),
            (Refusal::Stalled, true, false, false),
            (Refusal::Status(500), false, false, false),
            (Refusal::Status(502), false, true, false),
            (Refusal::Status(404), false, true, false),
            (Refusal::Redirect, false, true, false),
            (Refusal::BadResponse, true, true, false),
        ] {
            for (speech_path, counts) in [(true, speech), (false, media)] {
                let generation = chooser.lock().generation;
                chooser.lock().failed = None;
                let watch = Watch {
                    chooser: Arc::downgrade(&chooser),
                    generation,
                    speech: speech_path,
                };
                watch.report(refusal, reading);
                assert_eq!(
                    chooser.lock().failed.is_some(),
                    counts,
                    "{refusal:?} {reading} {speech_path}"
                );
            }
        }
    }

    #[test]
    fn each_failure_in_a_row_doubles_the_pause() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut state = State::new(false, PAUSE);
        state.learn(FIRST);
        passes(&mut state);
        let lost = |state: &mut State, seconds| {
            let generation = state.generation;
            assert!(state.lost(generation, Reason::Unreachable, at(seconds)));
            state.serving(Way::Connection, at(seconds));
        };
        let back = |state: &mut State, seconds: u64| {
            passes(state);
            assert_eq!(state.wanted(at(seconds - 1)), Way::Connection, "{seconds}");
            assert_eq!(state.wanted(at(seconds)), Way::Https, "{seconds}");
            state.serving(Way::Https, at(seconds));
        };
        state.serving(Way::Https, at(0));
        lost(&mut state, 0);
        lost(&mut state, 100);
        back(&mut state, 600);
        lost(&mut state, 700);
        back(&mut state, 700 + 1200);
        lost(&mut state, 2000);
        back(&mut state, 2000 + 2400);
        let generation = state.generation;
        state.delivered(generation.wrapping_sub(1), true);
        lost(&mut state, 5000);
        back(&mut state, 5000 + 4800);
        state.delivered(generation, true);
        lost(&mut state, 10_000);
        back(&mut state, 10_000 + 600);
        lost(&mut state, 11_000);
        back(&mut state, 11_000 + 1200);
        assert!(state.learn(OTHER));
        passes(&mut state);
        lost(&mut state, 20_000);
        back(&mut state, 20_000 + 600);
    }

    #[test]
    fn media_that_plays_does_not_prove_that_answers_arrive() {
        for (reason, speech, left) in [
            (Reason::Unreachable, false, 0),
            (Reason::Unreachable, true, 0),
            (Reason::NotDelivered, false, 1),
            (Reason::NotDelivered, true, 0),
        ] {
            let mut state = State::new(false, PAUSE);
            state.learn(FIRST);
            passes(&mut state);
            let generation = state.generation;
            assert!(state.lost(generation, reason, Instant::now()));
            state.delivered(generation, speech);
            assert_eq!(state.failures, left, "{reason:?} {speech}");
        }
        for (speech, reason) in [(true, Reason::NotDelivered), (false, Reason::Unreachable)] {
            let chooser = chooser(false);
            chooser.learn(FIRST);
            let watch = Watch {
                chooser: Arc::downgrade(&chooser),
                generation: chooser.lock().generation,
                speech,
            };
            watch.report(Refusal::Io, false);
            assert_eq!(chooser.lock().failed, Some(reason));
        }
    }

    #[test]
    fn media_that_fails_after_a_lost_answer_does_not_hide_it() {
        let mut state = State::new(false, PAUSE);
        state.learn(FIRST);
        passes(&mut state);
        let generation = state.generation;
        let now = Instant::now();
        state.lost(generation, Reason::NotDelivered, now);
        state.lost(generation, Reason::Unreachable, now);
        state.delivered(generation, false);
        assert_eq!(state.failures, 1);
        state.delivered(generation, true);
        assert_eq!(state.failures, 0);
        state.lost(generation, Reason::Unreachable, now + PAUSE);
        state.delivered(generation, false);
        assert_eq!(state.failures, 0);
    }

    #[test]
    fn connections_that_are_gone_leave_no_listener() {
        let chooser = chooser(false);
        let _stays = chooser.attach(Way::Connection).unwrap();
        for _ in 0..20 {
            chooser.attach(Way::Connection).unwrap();
        }
        assert!(chooser.listeners.lock().unwrap().len() <= 2);
    }

    #[test]
    fn a_plain_address_counts_only_for_the_connection_that_named_it() {
        const MEDIA: &str = "https://ha.example:8123/api/esphome/ffmpeg_proxy/a/b.wav?token=t";
        let chooser = chooser(false);
        let clock = answering(NOW);
        chooser.attend(&clock);
        chooser.learn(PLAIN);
        chooser.leave();
        assert!(chooser.lock().open_clock().is_none());
        chooser.attend(&clock);
        assert!(chooser.lock().open_clock().is_some());
        chooser.hint(MEDIA);
        assert!(!chooser.awaits(MEDIA));
        chooser.attend(&answering(NOW));
        assert_eq!(chooser.wanted(), Way::Connection);
        chooser.hint(MEDIA);
        assert!(chooser.awaits(MEDIA));
        chooser.attend(&answering(NOW));
        assert!(chooser.awaits(MEDIA));
    }

    #[test]
    fn a_client_that_leaves_the_voice_no_longer_gives_the_time() {
        let (voice, chooser, _output, addr) = served();
        let (mut client, _) = satellite(addr);
        let attended = |client: &mut NoiseClient, wanted: bool| {
            sync(client);
            assert_eq!(voice.status().subscribed, wanted);
            assert_eq!(chooser.lock().open_clock().is_some(), wanted);
        };
        attended(&mut client, true);
        client.send(SUBSCRIBE_REQUEST as u16, &[]);
        attended(&mut client, false);
        subscribe(&mut client, 1);
        attended(&mut client, true);
    }

    #[test]
    fn what_is_missing_has_a_name() {
        const MEDIA: &str = "https://ha.example:8123/api/esphome/ffmpeg_proxy/a/b.wav?token=t";
        let chooser = chooser(false);
        assert_eq!(chooser.missing(MEDIA), Some(Notice::NoHttps));
        chooser.learn(FIRST);
        assert_eq!(chooser.missing(MEDIA), Some(Notice::Checking));
        assert_eq!(chooser.missing(OTHER), Some(Notice::NoHttps));
        let generation = chooser.lock().generation;
        chooser.checked(generation, Err(Reason::Untrusted));
        assert_eq!(chooser.missing(MEDIA), Some(Notice::NoHttps));
        chooser.checked(generation, Ok(SocketAddr::from(([192, 0, 2, 7], 8123))));
        assert_eq!(chooser.missing(OTHER), None);
    }

    #[test]
    fn the_pause_stops_growing_after_a_day() {
        let start = Instant::now();
        let day = Duration::from_secs(24 * 3600);
        for (pause, longest) in [(PAUSE, day), (day * 2, day * 2)] {
            let mut state = State::new(false, pause);
            state.learn(FIRST);
            state.failures = 40;
            let generation = state.generation;
            assert!(state.lost(generation, Reason::Unreachable, start));
            assert_eq!(state.held, Some(start + longest));
        }
    }

    #[test]
    fn an_announcement_teaches_only_when_no_address_is_known_or_it_was_refused() {
        const MEDIA: &str = "https://ha.example:8123/api/esphome/ffmpeg_proxy/a/b.wav?token=t";
        const AWAY: &str = "https://other.example/api/esphome/ffmpeg_proxy/a/b.wav";
        let mut state = State::new(false, PAUSE);
        assert!(!state.learn(MEDIA));
        for url in [
            PLAIN,
            ELSEWHERE,
            "http://192.0.2.7:8123/api/esphome/ffmpeg_proxy/a",
            "https://ha.example:8123/local/a.wav",
        ] {
            assert!(!state.hint(url), "{url}");
            assert!(state.named == Named::Nothing, "{url}");
        }
        assert!(state.hint(MEDIA));
        assert!(state.check == Check::Pending && state.due);
        assert!(!state.hint(AWAY));
        passes(&mut state);
        assert!(!state.hint(AWAY));
        assert!(!state.hint(OTHER));
        fails(&mut state, Reason::WrongName);
        assert!(!state.hint(MEDIA));
        assert!(!state.hint(PLAIN));
        assert!(state.check == Check::Refused(Reason::WrongName));
        assert!(state.hint(OTHER));
        assert!(state.check == Check::Pending);

        let mut state = State::new(false, PAUSE);
        assert!(state.learn(PLAIN));
        assert!(!state.hint(MEDIA));
        assert!(state.check == Check::Refused(Reason::NoHttps));

        let chooser = chooser(false);
        chooser.learn(FIRST);
        let generation = chooser.lock().generation;
        chooser.checked(generation, Ok(SocketAddr::from(([192, 0, 2, 7], 8123))));
        chooser.lock().serving(Way::Https, Instant::now());
        chooser.checked(generation, Err(Reason::Unreachable));
        assert!(!chooser.lock().hint(AWAY));
        chooser.lock().serving(Way::Connection, Instant::now());
        assert!(chooser.lock().hint(AWAY));
    }

    #[test]
    fn a_failed_periodic_check_keeps_the_address_until_the_way_has_changed() {
        let addr: SocketAddr = "192.0.2.7:8123".parse().unwrap();
        let now = Instant::now();
        let chooser = chooser(false);
        chooser.learn(FIRST);
        let generation = chooser.lock().generation;
        chooser.checked(generation, Ok(addr));
        chooser.lock().serving(Way::Https, now);
        chooser.checked(generation, Err(Reason::Unreachable));
        assert_eq!(chooser.wanted(), Way::Connection);
        assert!(!chooser.origins().is_empty());
        assert!(!chooser.awaits(FIRST));
        chooser.lock().serving(Way::Https, now);
        assert!(!chooser.origins().is_empty());
        chooser.lock().serving(Way::Connection, now);
        assert!(chooser.origins().is_empty());
        chooser.checked(generation, Ok(addr));
        chooser.checked(generation, Err(Reason::Unreachable));
        assert!(chooser.origins().is_empty());
        chooser.checked(generation, Ok(addr));
        chooser.lock().serving(Way::Https, now);
        chooser.learn(OTHER);
        assert!(chooser.origins().is_empty());
    }

    #[test]
    fn an_address_that_waits_for_its_check_is_waited_for() {
        const MEDIA: &str = "https://ha.example:8123/api/esphome/ffmpeg_proxy/a/b.wav?token=t";
        assert_eq!(HOLD, Duration::from_secs(8));
        let addr: SocketAddr = "192.0.2.7:8123".parse().unwrap();
        let chooser = chooser(false);
        assert!(!chooser.awaits(FIRST));
        chooser.learn(FIRST);
        assert!(chooser.awaits(FIRST) && chooser.awaits(MEDIA));
        for url in [OTHER, PLAIN, ELSEWHERE] {
            assert!(!chooser.awaits(url), "{url}");
        }
        let soon = |millis| Instant::now() + Duration::from_millis(millis);
        let running = AtomicBool::new(false);
        let started = Instant::now();
        assert!(chooser.settled(FIRST, &running, soon(30_000)).is_none());
        let clock = answering(NOW);
        chooser.attend(&clock);
        let closer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            clock.close();
        });
        assert!(chooser.settled(FIRST, &running, soon(30_000)).is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
        closer.join().unwrap();
        chooser.attend(&answering(NOW));

        let started = Instant::now();
        assert!(chooser.settled(FIRST, &running, soon(150)).is_none());
        assert!(started.elapsed() >= Duration::from_millis(150));
        assert!(chooser.awaits(FIRST));

        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let stopper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            stop.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        assert!(chooser.settled(FIRST, &cancel, soon(30_000)).is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
        stopper.join().unwrap();

        let generation = chooser.lock().generation;
        let checking = Arc::clone(&chooser);
        let check = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            checking.checked(generation, Ok(addr));
        });
        let started = Instant::now();
        let (origin, path) = chooser.settled(MEDIA, &running, soon(30_000)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(origin.secured());
        assert_eq!(path, "/api/esphome/ffmpeg_proxy/a/b.wav?token=t");
        check.join().unwrap();
        assert!(chooser.settled(MEDIA, &cancel, soon(30_000)).is_none());

        chooser.learn(OTHER);
        let generation = chooser.lock().generation;
        let checking = Arc::clone(&chooser);
        let check = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            checking.checked(generation, Err(Reason::Untrusted));
        });
        let started = Instant::now();
        assert!(chooser.settled(OTHER, &running, soon(30_000)).is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
        check.join().unwrap();
    }
}
