#![allow(dead_code)]

use opendot_flasher::api::{Action, Backend, LinkKind, Mirror, Mode, Outcome, Snapshot, Stop};
use opendot_flasher::serve::assets::{Asset, Assets};
use opendot_flasher::serve::{Config, Limits, Server, Wifi};
use std::borrow::Cow;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tungstenite::Message;
use tungstenite::protocol::{Role, WebSocket};

pub fn blank() -> Snapshot {
    Snapshot {
        version: 1,
        host: "companion",
        folder: "session".into(),
        second: None,
        nonce: "0123456789abcdef".into(),
        at: "forward/preflight".into(),
        mode: Mode::Forward,
        position: 0,
        rollback: None,
        can_rollback: false,
        can_go_back: false,
        link: LinkKind::None,
        busy: None,
        error: None,
        log: Vec::new(),
        verified: Vec::new(),
        seq: None,
        flasher: false,
        versions: Vec::new(),
        approved: false,
        uboots: Vec::new(),
        pair: false,
        releases: None,
        keys: None,
        key_files: Vec::new(),
        helper: Vec::new(),
        unconfirmed: Vec::new(),
        started: false,
        mirror: Mirror::None,
        kept: true,
        first: None,
        barred: false,
        stamped: None,
        seen: None,
        demo: None,
        simple: None,
        language: None,
    }
}

pub struct Mock {
    state: Mutex<(Snapshot, u64)>,
    changed: Condvar,
    pub acts: Mutex<Vec<String>>,
    pub files: Mutex<Vec<(String, Vec<u8>)>>,
    pub act_delay: Mutex<Duration>,
    pub file_delay: Mutex<Duration>,
    pub receiving: AtomicBool,
    pub refuse_files: AtomicBool,
    pub started: AtomicBool,
    pub takes: AtomicBool,
    pub simple_view: AtomicBool,
    pub stopped: AtomicBool,
}

impl Mock {
    pub fn new() -> Arc<Mock> {
        Arc::new(Mock {
            state: Mutex::new((blank(), 1)),
            changed: Condvar::new(),
            acts: Mutex::new(Vec::new()),
            files: Mutex::new(Vec::new()),
            act_delay: Mutex::new(Duration::ZERO),
            file_delay: Mutex::new(Duration::ZERO),
            receiving: AtomicBool::new(false),
            refuse_files: AtomicBool::new(false),
            started: AtomicBool::new(false),
            takes: AtomicBool::new(false),
            simple_view: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        })
    }

    pub fn edit(&self, change: impl FnOnce(&mut Snapshot)) {
        let mut state = self.state.lock().unwrap();
        change(&mut state.0);
        state.1 += 1;
        self.changed.notify_all();
    }
}

impl Backend for Mock {
    fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().0.clone()
    }

    fn wait(&self, seen: u64, limit: Duration) -> u64 {
        let state = self.state.lock().unwrap();
        if state.1 != seen || limit.is_zero() {
            return state.1;
        }
        let (state, _) = self
            .changed
            .wait_timeout_while(state, limit, |state| state.1 == seen)
            .unwrap();
        state.1
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        self.started.store(true, Ordering::SeqCst);
        if !matches!(action, Action::Reveal | Action::Language { .. }) {
            let end = std::time::Instant::now() + *self.act_delay.lock().unwrap();
            while std::time::Instant::now() < end && !self.stopped.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.acts.lock().unwrap().push(format!("{action:?}"));
        match action {
            Action::Reveal => Ok(Some("answer-text".into())),
            Action::Boot => Err(Stop::new("E_LINK", "The Echo did not answer.")),
            _ => Ok(None),
        }
    }

    fn stop_waiting(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn wifi_allowed(&self) -> bool {
        !self.simple_view.load(Ordering::SeqCst)
    }

    fn nudge(&self, _action: &Action) -> bool {
        self.takes.load(Ordering::SeqCst)
    }

    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
        if self.refuse_files.load(Ordering::SeqCst) {
            return Err(Stop::new("E_STATE", "A write is running."));
        }
        self.receiving.store(true, Ordering::SeqCst);
        let mut data = Vec::new();
        body.read_to_end(&mut data)
            .map_err(|error| Stop::new("E_FILE", error.to_string()))?;
        std::thread::sleep(*self.file_delay.lock().unwrap());
        assert_eq!(data.len() as u64, size);
        self.files.lock().unwrap().push((role.to_owned(), data));
        Ok(())
    }
}

pub struct MockWifi;

impl Wifi for MockWifi {
    fn provision(
        &self,
        ssid: &str,
        _password: &str,
        on_state: &mut dyn FnMut(&str),
    ) -> Outcome<()> {
        on_state("authorization");
        on_state("authorized");
        on_state("provisioning");
        if ssid == "broken" {
            return Err(Stop::new("E_WIFI", "The Echo refused the Wi-Fi."));
        }
        on_state("provisioned");
        Ok(())
    }
}

pub fn assets() -> Assets {
    Assets::new(vec![Asset {
        path: "index.html".into(),
        bytes: Cow::Borrowed(b"<!DOCTYPE html><title>ok</title>"),
        content_type: "text/html; charset=utf-8",
    }])
}

pub fn quick() -> Limits {
    Limits {
        header_time: Duration::from_secs(2),
        body_idle: Duration::from_secs(2),
        auth_time: Duration::from_millis(400),
        poll: Duration::from_millis(20),
        ..Limits::default()
    }
}

pub struct Fixture {
    pub server: Server,
    pub mock: Arc<Mock>,
}

pub fn start() -> Fixture {
    start_with(quick(), None)
}

pub fn start_with(limits: Limits, wifi: Option<Arc<dyn Wifi>>) -> Fixture {
    let mock = Mock::new();
    let backend: Arc<dyn Backend> = mock.clone();
    let server = Server::start(Config {
        port: 0,
        backend,
        assets: assets(),
        wifi,
        limits,
    })
    .unwrap();
    Fixture { server, mock }
}

pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

pub fn parse_answer(raw: &[u8]) -> Answer {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("no header end");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    Answer {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

pub fn raw(port: u16, bytes: &[u8]) -> Answer {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let _ = stream.write_all(bytes);
    let mut data = Vec::new();
    let _ = stream.read_to_end(&mut data);
    parse_answer(&data)
}

pub fn host(port: u16) -> (String, String) {
    ("Host".into(), format!("127.0.0.1:{port}"))
}

pub fn origin(port: u16) -> (String, String) {
    ("Origin".into(), format!("http://127.0.0.1:{port}"))
}

pub fn pair(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

pub fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Answer {
    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    raw(port, &bytes)
}

pub fn json_headers(port: u16, length: usize) -> Vec<(String, String)> {
    vec![
        host(port),
        origin(port),
        pair("Content-Type", "application/json"),
        pair("Content-Length", &length.to_string()),
    ]
}

pub fn get(port: u16, path: &str) -> Answer {
    request(port, "GET", path, &[host(port)], b"")
}

pub fn redeem(fixture: &Fixture) -> String {
    let code = fixture.server.new_code();
    let port = fixture.server.port();
    let body = serde_json::json!({ "code": code }).to_string();
    let answer = request(
        port,
        "POST",
        "/api/token",
        &json_headers(port, body.len()),
        body.as_bytes(),
    );
    assert_eq!(answer.status, 200, "{}", answer.text());
    answer.json()["token"].as_str().unwrap().to_owned()
}

pub fn file_headers(
    port: u16,
    (token, page): (&str, &str),
    role: &str,
    length: usize,
) -> Vec<(String, String)> {
    vec![
        host(port),
        origin(port),
        pair("Authorization", &format!("Bearer {token}")),
        pair("X-Opendot-Page", page),
        pair("X-Opendot-Role", role),
        pair("Content-Type", "application/octet-stream"),
        pair("Content-Length", &length.to_string()),
    ]
}

pub fn upgrade(port: u16, extra: &[(String, String)]) -> (u16, Option<TcpStream>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut head = String::from("GET /api/session HTTP/1.1\r\n");
    let mut headers = vec![
        host(port),
        pair("Upgrade", "websocket"),
        pair("Connection", "Upgrade"),
        pair("Sec-WebSocket-Version", "13"),
        pair("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ];
    headers.extend_from_slice(extra);
    for (name, value) in &headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    let mut data = Vec::new();
    let mut byte = [0u8; 1];
    while !data.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).unwrap_or(0) == 0 {
            break;
        }
        data.push(byte[0]);
    }
    let answer = parse_answer(&data);
    if answer.status == 101 {
        (101, Some(stream))
    } else {
        (answer.status, None)
    }
}

pub type Client = WebSocket<TcpStream>;

pub fn connect(port: u16) -> Client {
    let (status, stream) = upgrade(port, &[origin(port)]);
    assert_eq!(status, 101);
    let stream = stream.unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    WebSocket::from_raw_socket(stream, Role::Client, None)
}

pub fn say(client: &mut Client, value: serde_json::Value) {
    client.send(Message::text(value.to_string())).unwrap();
}

pub enum Got {
    Json(serde_json::Value),
    Closed(u16),
    Nothing,
}

pub fn next(client: &mut Client, limit: Duration) -> Got {
    let until = Instant::now() + limit;
    while Instant::now() < until {
        match client.read() {
            Ok(Message::Text(text)) => {
                return Got::Json(serde_json::from_str(text.as_str()).unwrap());
            }
            Ok(Message::Close(frame)) => {
                return Got::Closed(frame.map_or(1005, |frame| u16::from(frame.code)));
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(
                tungstenite::Error::ConnectionClosed
                | tungstenite::Error::AlreadyClosed
                | tungstenite::Error::Protocol(
                    tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
                ),
            ) => {
                return Got::Closed(1006);
            }
            Err(tungstenite::Error::Io(_)) => return Got::Closed(1006),
            Err(other) => panic!("{other}"),
        }
    }
    Got::Nothing
}

pub fn next_of(client: &mut Client, kind: &str, limit: Duration) -> serde_json::Value {
    let until = Instant::now() + limit;
    while Instant::now() < until {
        if let Got::Json(value) = next(client, Duration::from_millis(300))
            && value["type"] == kind
        {
            return value;
        }
    }
    panic!("no {kind} message arrived");
}

pub fn authed(fixture: &Fixture) -> Client {
    let token = redeem(fixture);
    let mut client = connect(fixture.server.port());
    say(
        &mut client,
        serde_json::json!({ "type": "auth", "token": token }),
    );
    client
}

pub fn paged(fixture: &Fixture) -> (Client, String, String) {
    let token = redeem(fixture);
    let mut client = connect(fixture.server.port());
    say(
        &mut client,
        serde_json::json!({ "type": "auth", "token": token }),
    );
    let Got::Json(first) = next(&mut client, Duration::from_secs(5)) else {
        panic!("no first message arrived");
    };
    assert_eq!(first["type"], "page");
    let page = first["id"].as_str().unwrap().to_owned();
    next_of(&mut client, "snapshot", Duration::from_secs(5));
    (client, token, page)
}

pub fn closed(stream: &mut TcpStream) {
    let _ = stream.shutdown(Shutdown::Both);
}

pub fn pair_token() -> String {
    opendot_flasher::serve::security::random_secret()
}

pub struct Temp(pub std::path::PathBuf);

impl Temp {
    pub fn new() -> Temp {
        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let mut tag = [0u8; 4];
        getrandom::fill(&mut tag).unwrap();
        let name = format!(
            "odf-test-{}-{n}-{}",
            std::process::id(),
            tag.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Temp(path)
    }

    pub fn path(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }

    pub fn write(&self, name: &str, data: &[u8]) -> std::path::PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
