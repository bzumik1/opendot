pub mod assets;
pub mod browser;
pub mod console;
pub mod http;
pub mod security;
pub mod signal;
pub mod ws;

use crate::api::{Action, Backend, Go, Outcome, PlugPhase, Screen, Snapshot, Stop};
use assets::Assets;
use http::{ReadError, Reply, Request};
use security::{Reject, Rules, constant_eq, random_secret};
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub trait Wifi: Send + Sync {
    fn provision(&self, ssid: &str, password: &str, on_state: &mut dyn FnMut(&str)) -> Outcome<()>;
}

#[derive(Clone)]
pub struct Limits {
    pub header_bytes: usize,
    pub header_time: Duration,
    pub body_idle: Duration,
    pub auth_time: Duration,
    pub code_life: Duration,
    pub connections: usize,
    pub snapshot_gap: Duration,
    pub poll: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            header_bytes: 16 * 1024,
            header_time: Duration::from_secs(10),
            body_idle: Duration::from_secs(30),
            auth_time: Duration::from_secs(5),
            code_life: Duration::from_secs(60),
            connections: 32,
            snapshot_gap: Duration::from_millis(100),
            poll: Duration::from_millis(40),
        }
    }
}

pub struct Config {
    pub port: u16,
    pub backend: Arc<dyn Backend>,
    pub assets: Assets,
    pub wifi: Option<Arc<dyn Wifi>>,
    pub limits: Limits,
}

pub(crate) struct CodeState {
    value: Option<String>,
    issued: Instant,
    locked: bool,
}

pub(crate) struct Job {
    pub id: u64,
    pub action: Action,
    pub reply: Sender<ws::Out>,
}

pub(crate) struct Slot {
    pub page: String,
    pub kicked: AtomicBool,
    pub uploads: RwLock<()>,
}

impl Slot {
    pub fn new() -> Arc<Slot> {
        Arc::new(Slot {
            page: random_secret(),
            kicked: AtomicBool::new(false),
            uploads: RwLock::new(()),
        })
    }

    pub fn end(&self) {
        self.kicked.store(true, Ordering::SeqCst);
        drop(self.uploads.write());
    }

    fn ended(&self) -> bool {
        self.kicked.load(Ordering::SeqCst)
    }
}

pub(crate) struct Shared {
    pub rules: Rules,
    pub token: String,
    pub code: Mutex<CodeState>,
    pub backend: Arc<dyn Backend>,
    pub wifi: Option<Arc<dyn Wifi>>,
    pub assets: Assets,
    pub limits: Limits,
    pub stop: AtomicBool,
    pub connections: AtomicUsize,
    pub running: AtomicBool,
    pub queued: AtomicUsize,
    pub wifi_busy: AtomicBool,
    pub uploading: AtomicUsize,
    pub admission: Mutex<bool>,
    pub views: Mutex<()>,
    pub client: Mutex<Option<Arc<Slot>>>,
    pub jobs: Mutex<Option<Sender<Job>>>,
    pub on_redeem: Mutex<Option<Box<dyn FnMut() + Send>>>,
    pub on_quit: Mutex<Option<QuitHook>>,
    pub language: Mutex<Option<String>>,
}

pub type QuitHook = Box<dyn Fn(bool) -> bool + Send>;

pub struct Server {
    shared: Arc<Shared>,
    addr: SocketAddr,
    threads: Vec<JoinHandle<()>>,
}

impl Server {
    pub fn start(config: Config) -> io::Result<Server> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.port))?;
        let addr = listener.local_addr()?;
        let (jobs, queue) = mpsc::channel::<Job>();
        let shared = Arc::new(Shared {
            rules: Rules::new(addr.port()),
            token: random_secret(),
            code: Mutex::new(CodeState {
                value: None,
                issued: Instant::now(),
                locked: false,
            }),
            backend: config.backend,
            wifi: config.wifi,
            assets: config.assets,
            limits: config.limits,
            stop: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            running: AtomicBool::new(false),
            queued: AtomicUsize::new(0),
            wifi_busy: AtomicBool::new(false),
            uploading: AtomicUsize::new(0),
            admission: Mutex::new(false),
            views: Mutex::new(()),
            client: Mutex::new(None),
            jobs: Mutex::new(Some(jobs)),
            on_redeem: Mutex::new(None),
            on_quit: Mutex::new(None),
            language: Mutex::new(None),
        });
        let mut threads = Vec::new();
        let worker = Arc::clone(&shared);
        threads.push(
            thread::Builder::new()
                .name("worker".into())
                .spawn(move || {
                    for job in queue {
                        if worker.stop.load(Ordering::SeqCst) {
                            let stop = Stop::new("E_STATE", "The program is stopping.");
                            worker.queued.fetch_sub(1, Ordering::SeqCst);
                            let _ = job.reply.send(ws::Out::Result {
                                id: job.id,
                                outcome: Err(stop),
                            });
                            continue;
                        }
                        worker.running.store(true, Ordering::SeqCst);
                        let outcome = act(&worker, job.action);
                        worker.running.store(false, Ordering::SeqCst);
                        worker.queued.fetch_sub(1, Ordering::SeqCst);
                        let _ = job.reply.send(ws::Out::Result {
                            id: job.id,
                            outcome,
                        });
                    }
                })?,
        );
        let acceptor = Arc::clone(&shared);
        threads.push(
            thread::Builder::new()
                .name("accept".into())
                .spawn(move || {
                    for stream in listener.incoming() {
                        if acceptor.stop.load(Ordering::SeqCst) {
                            break;
                        }
                        let Ok(stream) = stream else { continue };
                        if acceptor.connections.fetch_add(1, Ordering::SeqCst)
                            >= acceptor.limits.connections
                        {
                            acceptor.connections.fetch_sub(1, Ordering::SeqCst);
                            refuse(&acceptor, stream);
                            continue;
                        }
                        let shared = Arc::clone(&acceptor);
                        let spawned = thread::Builder::new()
                            .name("connection".into())
                            .stack_size(512 * 1024)
                            .spawn(move || {
                                let _guard = Counted(Arc::clone(&shared));
                                connection(&shared, stream);
                            });
                        if spawned.is_err() {
                            acceptor.connections.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                })?,
        );
        Ok(Server {
            shared,
            addr,
            threads,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn new_code(&self) -> String {
        let code = random_secret();
        if let Ok(mut state) = self.shared.code.lock() {
            state.value = Some(code.clone());
            state.issued = Instant::now();
            state.locked = false;
        }
        code
    }

    pub fn set_on_redeem(&self, hook: Box<dyn FnMut() + Send>) {
        if let Ok(mut slot) = self.shared.on_redeem.lock() {
            *slot = Some(hook);
        }
    }

    pub fn busy(&self) -> bool {
        working(&self.shared)
    }

    pub fn connected(&self) -> bool {
        self.shared
            .client
            .lock()
            .is_ok_and(|client| client.as_ref().is_some_and(|slot| !slot.ended()))
    }

    pub fn set_on_quit(&self, hook: QuitHook) {
        if let Ok(mut slot) = self.shared.on_quit.lock() {
            *slot = Some(hook);
        }
    }

    pub fn set_language(&self, language: Option<&str>) {
        if let Ok(mut slot) = self.shared.language.lock() {
            *slot = language.map(str::to_owned);
        }
    }

    pub fn language(&self) -> Option<String> {
        self.shared
            .language
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    pub fn stop_waiting_for_person(&self) -> bool {
        let waiting = waits_for_person(&self.shared.backend.snapshot());
        if waiting {
            self.shared.backend.stop_waiting();
        }
        waiting
    }

    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.backend.stop_waiting();
        if let Ok(mut jobs) = self.shared.jobs.lock() {
            jobs.take();
        }
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(500));
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if !self.threads.is_empty() {
            self.stop();
        }
    }
}

pub fn waits_for_person(snapshot: &Snapshot) -> bool {
    snapshot.simple.as_ref().is_some_and(|simple| {
        simple.screen == Screen::Plug
            && simple.plug.is_some_and(|plug| {
                matches!(
                    plug.phase,
                    PlugPhase::Unplug | PlugPhase::Wait | PlugPhase::Replug
                )
            })
    })
}

fn act(shared: &Shared, action: Action) -> Outcome<Option<String>> {
    if !matches!(
        action,
        Action::Simple {
            run: Go::Expert | Go::Home,
            ..
        }
    ) {
        return shared.backend.act(action);
    }
    let _views = shared.views.lock().unwrap_or_else(PoisonError::into_inner);
    if shared.wifi_busy.load(Ordering::SeqCst) {
        return Err(Stop::new(
            "E_BUSY",
            "The Wi-Fi setup is running. Wait until it is done.",
        ));
    }
    shared.backend.act(action)
}

pub(crate) fn admit(shared: &Shared) -> Option<MutexGuard<'_, bool>> {
    let closed = shared
        .admission
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    (!*closed).then_some(closed)
}

fn working(shared: &Shared) -> bool {
    shared.running.load(Ordering::SeqCst)
        || shared.queued.load(Ordering::SeqCst) > 0
        || shared.uploading.load(Ordering::SeqCst) > 0
        || shared.wifi_busy.load(Ordering::SeqCst)
        || shared.backend.snapshot().busy.is_some()
}

struct Counted(Arc<Shared>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

fn refuse(shared: &Shared, mut stream: TcpStream) {
    let body = http::error_body("E_BUSY", "Too many connections.");
    let _ = http::write_reply(&mut stream, &shared.rules, &Reply::json(503, &body));
}

fn send(shared: &Shared, stream: &mut TcpStream, reply: &Reply<'_>) {
    let _ = http::write_reply(stream, &shared.rules, reply);
    http::finish(stream);
}

fn fail(shared: &Shared, stream: &mut TcpStream, status: u16, code: &str, text: &str) {
    let body = http::error_body(code, text);
    send(shared, stream, &Reply::json(status, &body));
}

fn connection(shared: &Arc<Shared>, mut stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let read = http::read_request(
        &mut stream,
        shared.limits.header_bytes,
        shared.limits.header_time,
    );
    let (request, rest) = match read {
        Ok(pair) => pair,
        Err(ReadError::Timeout) => {
            return fail(
                shared,
                &mut stream,
                408,
                "E_REQUEST",
                "The request took too long.",
            );
        }
        Err(ReadError::TooLarge) => {
            return fail(
                shared,
                &mut stream,
                431,
                "E_REQUEST",
                "The request header is too large.",
            );
        }
        Err(ReadError::Bad) => {
            return fail(
                shared,
                &mut stream,
                400,
                "E_REQUEST",
                "The request is not valid.",
            );
        }
        Err(ReadError::Closed | ReadError::Io(_)) => return,
    };
    let upgrade = request.target == "/api/session";
    if let Err(Reject { status, text }) = shared.rules.check(&request, upgrade) {
        return fail(shared, &mut stream, status, "E_REQUEST", text);
    }
    if request.header("expect").is_some() {
        return fail(
            shared,
            &mut stream,
            417,
            "E_REQUEST",
            "Expect is not supported.",
        );
    }
    let target = request.target.as_str();
    match (request.method.as_str(), target) {
        ("POST", "/api/token") => token_route(shared, &mut stream, &request, rest),
        ("POST", "/api/file") => file_route(shared, &mut stream, &request, rest),
        ("GET", "/api/session") => session_route(shared, stream, &request),
        ("POST", "/api/quit") => quit_route(shared, &mut stream, &request),
        (_, path) if path == "/api" || path.starts_with("/api/") => {
            let known = matches!(
                path,
                "/api/token" | "/api/file" | "/api/session" | "/api/quit"
            );
            if known {
                fail(
                    shared,
                    &mut stream,
                    405,
                    "E_REQUEST",
                    "This path does not take this method.",
                );
            } else {
                fail(shared, &mut stream, 404, "E_REQUEST", "Not found.");
            }
        }
        ("GET", path) => static_route(shared, &mut stream, &request, path),
        _ => fail(
            shared,
            &mut stream,
            405,
            "E_REQUEST",
            "This path does not take this method.",
        ),
    }
}

fn quit_route(shared: &Shared, stream: &mut TcpStream, request: &Request) {
    if let Err((status, text)) = authorized(shared, request) {
        return fail(shared, stream, status, "E_AUTH", text);
    }
    if !matches!(request.content_length(), Ok(Some(0))) {
        return fail(
            shared,
            stream,
            400,
            "E_REQUEST",
            "This request has no body.",
        );
    }
    if holder(shared, request).is_none() {
        return fail(
            shared,
            stream,
            409,
            "E_STATE",
            "This page does not hold the session any more.",
        );
    }
    let mut closed = shared
        .admission
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let working = working(shared);
    let answer = shared
        .on_quit
        .lock()
        .ok()
        .and_then(|hook| hook.as_ref().map(|hook| hook(working)));
    if answer == Some(true) {
        *closed = true;
    }
    drop(closed);
    match answer {
        Some(true) => send(shared, stream, &Reply::empty(204)),
        Some(false) => fail(
            shared,
            stream,
            409,
            "E_BUSY",
            "The Echo is being worked on. Quit when it is done.",
        ),
        None => fail(shared, stream, 404, "E_REQUEST", "Not found."),
    }
}

fn static_route(shared: &Shared, stream: &mut TcpStream, request: &Request, path: &str) {
    match request.content_length() {
        Ok(None | Some(0)) => {}
        _ => {
            return fail(
                shared,
                stream,
                400,
                "E_REQUEST",
                "A GET request has no body.",
            );
        }
    }
    match shared.assets.get(path) {
        Some(asset) => {
            let reply = Reply {
                status: 200,
                content_type: asset.content_type,
                body: &asset.bytes,
                extra: Vec::new(),
            };
            send(shared, stream, &reply);
        }
        None => fail(shared, stream, 404, "E_REQUEST", "Not found."),
    }
}

struct Body<'a> {
    stream: &'a mut TcpStream,
    first: io::Cursor<Vec<u8>>,
    left: u64,
    idle: Duration,
    page: Option<(&'a Slot, Duration)>,
}

impl Body<'_> {
    fn receive(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let Some((slot, poll)) = self.page else {
            self.stream.set_read_timeout(Some(self.idle))?;
            return self.stream.read(out);
        };
        self.stream.set_read_timeout(Some(poll))?;
        let until = Instant::now() + self.idle;
        loop {
            match self.stream.read(out) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) && !slot.ended()
                        && Instant::now() < until => {}
                other => return other,
            }
        }
    }
}

impl Read for Body<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || out.is_empty() {
            return Ok(0);
        }
        let wanted = out
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let count = match self.first.read(&mut out[..wanted])? {
            0 => self.receive(&mut out[..wanted])?,
            count => count,
        };
        if self.page.is_some_and(|(slot, _)| slot.ended()) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "another page took over the session",
            ));
        }
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the upload ended early",
            ));
        }
        self.left -= count as u64;
        Ok(count)
    }
}

fn media(request: &Request) -> Option<String> {
    request.header("content-type").map(|value| {
        value
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    })
}

fn token_route(shared: &Shared, stream: &mut TcpStream, request: &Request, rest: Vec<u8>) {
    if media(request).as_deref() != Some("application/json") {
        return fail(shared, stream, 415, "E_REQUEST", "The body must be JSON.");
    }
    let length = match request.content_length() {
        Ok(Some(length)) => length,
        Ok(None) => {
            return fail(
                shared,
                stream,
                411,
                "E_REQUEST",
                "Content-Length is required.",
            );
        }
        Err(text) => return fail(shared, stream, 411, "E_REQUEST", text),
    };
    if length > 1024 {
        return fail(shared, stream, 413, "E_REQUEST", "The body is too large.");
    }
    let mut data = Vec::new();
    let mut body = Body {
        stream,
        first: io::Cursor::new(rest),
        left: length,
        idle: shared.limits.body_idle,
        page: None,
    };
    if body.read_to_end(&mut data).is_err() {
        return fail(shared, stream, 408, "E_REQUEST", "The body did not arrive.");
    }
    let code = serde_json::from_slice::<serde_json::Value>(&data)
        .ok()
        .and_then(|value| {
            value
                .get("code")
                .and_then(|code| code.as_str().map(str::to_owned))
        });
    let Some(code) = code else {
        return fail(
            shared,
            stream,
            400,
            "E_REQUEST",
            "The body must be {\"code\": \"...\"}.",
        );
    };
    if redeem(shared, &code) {
        let body = serde_json::json!({ "token": shared.token }).to_string();
        send(shared, stream, &Reply::json(200, body.as_bytes()));
        if let Ok(mut hook) = shared.on_redeem.lock()
            && let Some(hook) = hook.as_mut()
        {
            hook();
        }
    } else {
        fail(
            shared,
            stream,
            403,
            "E_CODE",
            "The code is not valid. Press Enter in the terminal for a new link.",
        );
    }
}

fn redeem(shared: &Shared, code: &str) -> bool {
    let Ok(mut state) = shared.code.lock() else {
        return false;
    };
    if state.locked {
        return false;
    }
    let fresh = state.issued.elapsed() <= shared.limits.code_life;
    let good = match state.value.take() {
        Some(value) => constant_eq(value.as_bytes(), code.as_bytes()) && fresh,
        None => false,
    };
    if !good {
        state.locked = true;
    }
    good
}

pub(crate) fn authorized(shared: &Shared, request: &Request) -> Result<(), (u16, &'static str)> {
    let Some(value) = request.header("authorization") else {
        return Err((401, "A token is required."));
    };
    let Some(token) = value.strip_prefix("Bearer ") else {
        return Err((401, "A token is required."));
    };
    if constant_eq(token.trim().as_bytes(), shared.token.as_bytes()) {
        Ok(())
    } else {
        Err((403, "The token is not valid."))
    }
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    name.len() <= 64
        && first.is_ascii_alphanumeric()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !name.contains("..")
}

pub fn role_limit(role: &str) -> Option<u64> {
    const SYSTEM: u64 = 258_048 * 508;
    match role {
        "flasher" => return Some(16_777_216),
        "uboot" | "uboot_a" | "uboot_b" => return Some(258_048 * 4),
        "approved" => return Some(16_384),
        "package/SHA256SUMS" => return Some(1_048_576),
        _ => {}
    }
    let parts: Vec<&str> = role.split('/').collect();
    match parts.as_slice() {
        ["package", version, file] if valid_name(version) && valid_name(file) => Some(SYSTEM),
        ["public", name] if valid_name(name) => Some(256),
        ["stage", name] if valid_name(name) => Some(65_536),
        _ => None,
    }
}

fn status_for(code: &str) -> u16 {
    match code {
        "E_SIZE" => 413,
        "E_BUSY" | "E_STATE" => 409,
        _ => 400,
    }
}

fn holder(shared: &Shared, request: &Request) -> Option<Arc<Slot>> {
    let page = request.header("x-opendot-page")?;
    let current = shared.client.lock().ok()?;
    let slot = current.as_ref()?;
    (request.count("x-opendot-page") == 1 && constant_eq(page.as_bytes(), slot.page.as_bytes()))
        .then(|| Arc::clone(slot))
}

fn file_route(shared: &Shared, stream: &mut TcpStream, request: &Request, rest: Vec<u8>) {
    if let Err((status, text)) = authorized(shared, request) {
        return fail(shared, stream, status, "E_AUTH", text);
    }
    if media(request).as_deref() != Some("application/octet-stream") {
        return fail(
            shared,
            stream,
            415,
            "E_REQUEST",
            "The body must be application/octet-stream.",
        );
    }
    let length = match request.content_length() {
        Ok(Some(length)) => length,
        Ok(None) => {
            return fail(
                shared,
                stream,
                411,
                "E_REQUEST",
                "Content-Length is required.",
            );
        }
        Err(text) => return fail(shared, stream, 411, "E_REQUEST", text),
    };
    if request.count("x-opendot-role") != 1 {
        return fail(
            shared,
            stream,
            400,
            "E_ARGS",
            "One X-Opendot-Role header is required.",
        );
    }
    let role = request.header("x-opendot-role").unwrap_or("").to_owned();
    let Some(limit) = role_limit(&role) else {
        return fail(
            shared,
            stream,
            400,
            "E_ARGS",
            "This file has no place in a session.",
        );
    };
    if length == 0 {
        return fail(shared, stream, 400, "E_SIZE", "The file is empty.");
    }
    if length > limit {
        return fail(
            shared,
            stream,
            413,
            "E_SIZE",
            "The file is larger than this role allows.",
        );
    }
    let slot = holder(shared, request);
    let upload = slot.as_ref().map(|slot| (slot, slot.uploads.read()));
    let outcome = match &upload {
        Some((slot, Ok(_))) if !slot.ended() => {
            let mut body = Body {
                stream,
                first: io::Cursor::new(rest),
                left: length,
                idle: shared.limits.body_idle,
                page: Some((slot, shared.limits.poll)),
            };
            match admit(shared) {
                Some(open) => {
                    shared.uploading.fetch_add(1, Ordering::SeqCst);
                    drop(open);
                    let outcome = shared.backend.put_file(&role, length, &mut body);
                    shared.uploading.fetch_sub(1, Ordering::SeqCst);
                    outcome
                }
                None => Err(Stop::new("E_STATE", "The program is stopping.")),
            }
        }
        _ => Err(Stop::new(
            "E_STATE",
            "This page does not hold the session any more.",
        )),
    };
    drop(upload);
    match outcome {
        Ok(()) => send(shared, stream, &Reply::empty(204)),
        Err(stop) => fail(
            shared,
            stream,
            status_for(&stop.code),
            &stop.code,
            &stop.text,
        ),
    }
}

fn session_route(shared: &Arc<Shared>, mut stream: TcpStream, request: &Request) {
    let key = request.header("sec-websocket-key").unwrap_or("");
    let key_ok = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(key)
            .map(|bytes| bytes.len() == 16)
            .unwrap_or(false)
    };
    let upgrade = request
        .header("upgrade")
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if !upgrade || !request.has_token("connection", "upgrade") {
        return fail(
            shared,
            &mut stream,
            426,
            "E_REQUEST",
            "This path is a WebSocket.",
        );
    }
    if request.header("sec-websocket-version") != Some("13")
        || request.count("sec-websocket-version") != 1
        || !key_ok
        || request.count("sec-websocket-key") != 1
    {
        return fail(
            shared,
            &mut stream,
            400,
            "E_REQUEST",
            "The WebSocket request is not valid.",
        );
    }
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let reply = Reply {
        status: 101,
        content_type: "",
        body: b"",
        extra: vec![
            ("Upgrade", "websocket".to_owned()),
            ("Connection", "Upgrade".to_owned()),
            ("Sec-WebSocket-Accept", accept),
        ],
    };
    if http::write_reply(&mut stream, &shared.rules, &reply).is_err() {
        return;
    }
    ws::session(shared, stream);
}
