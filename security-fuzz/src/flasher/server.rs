use super::messages::shape;
use crate::source::Source;
use opendot_flasher::api::{
    Action, Backend, KeyMode, KeyState, LinkKind, Mirror, Mode, Outcome, Snapshot, Stop,
};
use opendot_flasher::serve::assets::{Asset, Assets};
use opendot_flasher::serve::http::Request;
use opendot_flasher::serve::security::{Rules, constant_eq};
use opendot_flasher::serve::{Config, Limits, Server, Wifi, role_limit};
use serde_json::Value;
use std::borrow::Cow;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    pub role: String,
    pub size: u64,
    pub data: Vec<u8>,
    pub whole: bool,
}

#[derive(Default)]
pub struct Seen {
    pub acts: Vec<Value>,
    pub files: Vec<Upload>,
    pub wifi: Vec<(String, String)>,
    pub verdict: u8,
    pub rounds: u64,
}

#[derive(Default)]
pub struct Fake {
    pub seen: Mutex<Seen>,
}

impl Fake {
    pub fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub fn answer(verdict: u8) -> Outcome<()> {
    match verdict % 4 {
        0 => Ok(()),
        1 => Err(Stop::new("E_SIZE", "size")),
        2 => Err(Stop::new("E_STATE", "state")),
        _ => Err(Stop::new("E_ARGS", "args")),
    }
}

impl Backend for Fake {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            version: 1,
            host: "companion",
            folder: "session".to_owned(),
            second: None,
            nonce: "0011223344556677".to_owned(),
            at: "connect".to_owned(),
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
            keys: Some(KeyState {
                mode: KeyMode::Import,
                device_pub: None,
            }),
            key_files: Vec::new(),
            helper: Vec::new(),
            unconfirmed: Vec::new(),
            started: false,
            mirror: Mirror::None,
            kept: false,
            first: None,
            barred: false,
            stamped: None,
            seen: None,
            demo: None,
            simple: None,
            language: None,
        }
    }

    fn wait(&self, _seen: u64, _limit: Duration) -> u64 {
        self.seen().rounds
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        let mut seen = self.seen();
        seen.rounds += 1;
        seen.acts.push(shape(&action));
        match action {
            Action::Reveal => Ok(Some("shown".to_owned())),
            Action::Boot => Err(Stop::new("E_STATE", "refused")),
            _ => Ok(None),
        }
    }

    fn wifi_allowed(&self) -> bool {
        true
    }

    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
        let mut data = Vec::new();
        let whole = body.read_to_end(&mut data).is_ok();
        let mut seen = self.seen();
        seen.files.push(Upload {
            role: role.to_owned(),
            size,
            data,
            whole,
        });
        if whole {
            answer(seen.verdict)
        } else {
            Err(Stop::new("E_FILE", "short"))
        }
    }
}

impl Wifi for Fake {
    fn provision(&self, ssid: &str, password: &str, on_state: &mut dyn FnMut(&str)) -> Outcome<()> {
        on_state("provisioning");
        self.seen()
            .wifi
            .push((ssid.to_owned(), password.to_owned()));
        Ok(())
    }
}

pub struct Keys {
    pub port: u16,
    pub host: String,
    pub origin: String,
    pub token: String,
    pub code: String,
}

pub struct Bench {
    pub server: Server,
    pub fake: Arc<Fake>,
    pub token: String,
}

pub const INDEX: &[u8] = b"<!doctype html><title>page</title>";
pub const SCRIPT: &[u8] = b"'use strict';";

impl Bench {
    pub fn start() -> Bench {
        let fake = Arc::new(Fake::default());
        let assets = Assets::new(vec![
            Asset {
                path: "index.html".to_owned(),
                bytes: Cow::Borrowed(INDEX),
                content_type: "text/html; charset=utf-8",
            },
            Asset {
                path: "app.js".to_owned(),
                bytes: Cow::Borrowed(SCRIPT),
                content_type: "text/javascript; charset=utf-8",
            },
        ]);
        let limits = Limits {
            header_time: Duration::from_secs(4),
            body_idle: Duration::from_secs(4),
            auth_time: Duration::from_secs(4),
            snapshot_gap: Duration::from_millis(1),
            poll: Duration::from_millis(1),
            ..Limits::default()
        };
        let server = Server::start(Config {
            port: 0,
            backend: fake.clone(),
            assets,
            wifi: Some(fake.clone()),
            limits,
        })
        .unwrap();
        let mut bench = Bench {
            server,
            fake,
            token: String::new(),
        };
        let keys = bench.keys();
        let body = format!("{{\"code\":\"{}\"}}", keys.code);
        let reply = exchange(
            keys.port,
            format!(
                "POST /api/token HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                keys.host,
                keys.origin,
                body.len()
            )
            .as_bytes(),
        );
        let (status, body) = split(&reply).unwrap();
        assert_eq!(status, 200);
        let value: Value = serde_json::from_slice(body).unwrap();
        bench.token = value["token"].as_str().unwrap().to_owned();
        assert_eq!(bench.token.len(), 43);
        bench
    }

    pub fn keys(&self) -> Keys {
        let port = self.server.port();
        Keys {
            port,
            host: format!("127.0.0.1:{port}"),
            origin: format!("http://127.0.0.1:{port}"),
            token: self.token.clone(),
            code: self.server.new_code(),
        }
    }
}

pub fn connect(port: u16) -> TcpStream {
    let mut tries = 0;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => return stream,
            Err(error) if error.kind() == ErrorKind::AddrNotAvailable && tries < 2000 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("no connection to the server: {error}"),
        }
    }
}

pub fn exchange(port: u16, bytes: &[u8]) -> Vec<u8> {
    let mut stream = connect(port);
    let _ = stream.set_nodelay(true);
    let _ = stream.write_all(bytes);
    let _ = stream.shutdown(Shutdown::Write);
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => out.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => {
                assert!(
                    !matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
                    "the server kept a finished connection open"
                );
                break;
            }
        }
    }
    out
}

pub fn split(reply: &[u8]) -> Option<(u16, &[u8])> {
    let end = reply.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&reply[..end]).ok()?;
    let status: u16 = head.strip_prefix("HTTP/1.1 ")?.get(..3)?.parse().ok()?;
    let body = &reply[end + 4..];
    for wanted in [
        "\r\nContent-Security-Policy: default-src 'self'; connect-src 'self' ws://127.0.0.1:",
        "\r\nX-Content-Type-Options: nosniff\r\n",
        "\r\nCross-Origin-Resource-Policy: same-origin\r\n",
        "\r\nX-Frame-Options: DENY",
        "\r\nCache-Control: no-store\r\n",
    ] {
        assert!(head.contains(wanted), "a reply has no {wanted:?}");
    }
    if status == 101 || status == 204 {
        assert!(!head.contains("Content-Length"));
        if status == 204 {
            assert!(body.is_empty());
        }
    } else {
        let length = head
            .split("\r\n")
            .find_map(|line| line.strip_prefix("Content-Length: "))?;
        assert_eq!(length.parse::<usize>().ok()?, body.len());
        assert!(head.contains("\r\nConnection: close"));
    }
    Some((status, body))
}

pub struct Wish {
    pub method: &'static str,
    pub target: String,
    pub minor: u8,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

const METHODS: [&str; 6] = ["GET", "POST", "PUT", "OPTIONS", "HEAD", "DELETE"];
const TARGETS: [&str; 20] = [
    "/",
    "/index.html",
    "/app.js",
    "/missing",
    "/api",
    "/api/",
    "/api/token",
    "/api/file",
    "/api/session",
    "/api/other",
    "/api/token?x=1",
    "/api/file/",
    "/a/../index.html",
    "/a\\b",
    "*",
    "/apix",
    "//api/file",
    "/API/file",
    "/%2e%2e/index.html",
    "index.html",
];
const NAMES: [&str; 16] = [
    "host",
    "origin",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-dest",
    "authorization",
    "content-type",
    "content-length",
    "transfer-encoding",
    "expect",
    "x-opendot-role",
    "upgrade",
    "connection",
    "sec-websocket-version",
    "sec-websocket-key",
    "x-other",
];
pub const SOCKET_KEY: &str = "AAECAwQFBgcICQoLDA0ODw==";
const ROLES: [&str; 22] = [
    "flasher",
    "uboot",
    "uboot_a",
    "uboot_b",
    "approved",
    "package/SHA256SUMS",
    "package/v1.2/boot.fit",
    "package/v1.2/system.squashfs",
    "public/approver.pub",
    "stage/ssh_host_ed25519_key",
    "stage/x",
    "package/../x",
    "package/v1/../x",
    "public/.hidden",
    "public/a/b",
    "stage/",
    "/flasher",
    "Flasher",
    "package",
    "package/v1.2/a..b",
    "session.json",
    "backup/manifest.json",
];

fn value(source: &mut Source, name: &str, keys: &Keys, body: usize) -> String {
    let Keys {
        port,
        host,
        origin,
        token,
        ..
    } = keys;
    let list: Vec<String> = match name {
        "host" => vec![
            host.clone(),
            host.clone(),
            format!("localhost:{port}"),
            "127.0.0.1".to_owned(),
            format!("127.0.0.1:{}", port ^ 1),
            format!("evil.example:{port}"),
            format!("127.0.0.1:{port}."),
            format!("127.1:{port}"),
            format!("[::1]:{port}"),
        ],
        "origin" => vec![
            origin.clone(),
            origin.clone(),
            format!("http://localhost:{port}"),
            "null".to_owned(),
            "http://evil.example".to_owned(),
            format!("https://127.0.0.1:{port}"),
            format!("{origin}/"),
            format!("{origin}.evil.example"),
            origin.to_uppercase(),
        ],
        "sec-fetch-site" => ["same-origin", "none", "cross-site", "same-site", "None"]
            .map(str::to_owned)
            .to_vec(),
        "sec-fetch-mode" => ["navigate", "cors", "no-cors"].map(str::to_owned).to_vec(),
        "sec-fetch-dest" => ["document", "empty", "script"].map(str::to_owned).to_vec(),
        "authorization" => vec![
            format!("Bearer {token}"),
            format!("Bearer {token}"),
            format!("Bearer  {token}"),
            format!("bearer {token}"),
            format!("Bearer {}", &token[..42]),
            format!("Bearer {token}A"),
            format!("Bearer {}", "A".repeat(43)),
            format!("Basic {token}"),
            "Bearer".to_owned(),
            token.clone(),
        ],
        "content-type" => [
            "application/json",
            "application/octet-stream",
            "application/json; charset=utf-8",
            "Application/Octet-Stream ; x=1",
            "text/plain",
            "application/jsonx",
            "",
        ]
        .map(str::to_owned)
        .to_vec(),
        "content-length" => vec![
            body.to_string(),
            body.to_string(),
            (body + 1).to_string(),
            body.saturating_sub(1).to_string(),
            "0".to_owned(),
            String::new(),
            format!("+{body}"),
            format!("0{body}"),
            "1025".to_owned(),
            "16385".to_owned(),
            "999999999999999999".to_owned(),
            "9999999999999999999".to_owned(),
            "0x10".to_owned(),
        ],
        "transfer-encoding" => ["chunked", "identity"].map(str::to_owned).to_vec(),
        "expect" => vec!["100-continue".to_owned()],
        "x-opendot-role" => ROLES.map(str::to_owned).to_vec(),
        "upgrade" => ["websocket", "WebSocket", "h2c", "websocket, h2c"]
            .map(str::to_owned)
            .to_vec(),
        "connection" => ["Upgrade", "keep-alive, upgrade", "close", "Upgrade x", ""]
            .map(str::to_owned)
            .to_vec(),
        "sec-websocket-version" => ["13", "12", "13, 12"].map(str::to_owned).to_vec(),
        "sec-websocket-key" => [
            SOCKET_KEY,
            "AAECAwQFBgcICQoLDA0ODw",
            "AAECAwQFBgcICQoLDA0O",
            "AAECAwQFBgcICQoLDA0ODxA=",
            "!!ECAwQFBgcICQoLDA0ODw==",
            "",
        ]
        .map(str::to_owned)
        .to_vec(),
        _ => vec!["1".to_owned(), "..".to_owned()],
    };
    list[source.below(list.len())].clone()
}

fn header(source: &mut Source, name: &str, keys: &Keys, body: usize) -> (String, String) {
    (name.to_owned(), value(source, name, keys, body))
}

pub fn wish(source: &mut Source, keys: &Keys) -> Wish {
    let Keys {
        host,
        origin,
        token,
        code,
        ..
    } = keys;
    let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let (method, target, mut headers, body): (_, &str, _, Vec<u8>) = match source.below(7) {
        0 => (
            "GET",
            TARGETS[source.below(4)],
            vec![pair("host", host)],
            Vec::new(),
        ),
        1 => (
            "GET",
            TARGETS[source.below(4)],
            vec![
                pair("host", host),
                pair("sec-fetch-site", "cross-site"),
                pair("sec-fetch-mode", "navigate"),
                pair("sec-fetch-dest", "document"),
            ],
            Vec::new(),
        ),
        2 => {
            let body = match source.below(8) {
                0 => format!("{{\"code\":\"{code}x\"}}"),
                1 => format!("{{\"code\":[\"{code}\"]}}"),
                2 => format!("{{\"code\":\"{code}\""),
                3 => format!("[\"{code}\"]"),
                4 => format!("{{\"code\":\"{code}\",\"pad\":\"{}\"}}", "x".repeat(1000)),
                5 => format!("{{\"code\":\"\",\"code\":\"{code}\"}}"),
                _ => format!("{{\"code\":\"{code}\"}}"),
            };
            (
                "POST",
                "/api/token",
                vec![
                    pair("host", host),
                    pair("origin", origin),
                    pair("content-type", "application/json"),
                    pair("content-length", &body.len().to_string()),
                ],
                body.into_bytes(),
            )
        }
        3 => {
            let body = source.block().to_vec();
            (
                "POST",
                "/api/file",
                vec![
                    pair("host", host),
                    pair("origin", origin),
                    pair("authorization", &format!("Bearer {token}")),
                    pair("content-type", "application/octet-stream"),
                    pair("x-opendot-role", ROLES[source.below(11)]),
                    pair("content-length", &body.len().to_string()),
                ],
                body,
            )
        }
        4 => (
            "GET",
            "/api/session",
            vec![
                pair("host", host),
                pair("origin", origin),
                pair("upgrade", "websocket"),
                pair("connection", "Upgrade"),
                pair("sec-websocket-version", "13"),
                pair("sec-websocket-key", SOCKET_KEY),
            ],
            Vec::new(),
        ),
        _ => (
            source.pick(&METHODS),
            source.pick(&TARGETS),
            vec![pair("host", host), pair("origin", origin)],
            source.block().to_vec(),
        ),
    };
    let mut made = Wish {
        method,
        target: target.to_owned(),
        minor: 1,
        headers: Vec::new(),
        body,
    };
    for _ in 0..source.below(4) {
        let at = source.below(headers.len().max(1));
        match source.below(9) {
            0 if !headers.is_empty() => drop(headers.remove(at)),
            1 if !headers.is_empty() => {
                headers[at].1 = value(source, &headers[at].0.clone(), keys, made.body.len());
            }
            2 if !headers.is_empty() => headers.insert(0, headers[at].clone()),
            3 => {
                let name = source.pick(&NAMES);
                let new = header(source, name, keys, made.body.len());
                headers.insert(source.below(headers.len() + 1), new);
            }
            4 => made.method = source.pick(&METHODS),
            5 => made.target = source.pick(&TARGETS).to_owned(),
            6 => made.minor = 0,
            7 => made.body.truncate(source.below(made.body.len().max(1))),
            _ => made.body.extend_from_slice(source.block()),
        }
    }
    made.headers = headers;
    made
}

pub fn wire(source: &mut Source, wish: &Wish) -> Vec<u8> {
    let mut out = format!("{} {} HTTP/1.{}\r\n", wish.method, wish.target, wish.minor);
    for (name, value) in &wish.headers {
        let name = match source.byte() % 8 {
            0 => name.to_uppercase(),
            1 => name
                .split('-')
                .map(|part| {
                    let mut part = part.to_owned();
                    part[..1].make_ascii_uppercase();
                    part
                })
                .collect::<Vec<_>>()
                .join("-"),
            _ => name.clone(),
        };
        let gap = source.pick(&[" ", " ", " ", "", "\t", "  "]);
        let tail = source.pick(&["", "", "", " ", "\t "]);
        out.push_str(&format!("{name}:{gap}{value}{tail}\r\n"));
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(&wish.body);
    out
}

fn first<'a>(wish: &'a Wish, name: &str) -> Option<&'a str> {
    wish.headers
        .iter()
        .find(|(own, _)| own == name)
        .map(|(_, value)| value.as_str())
}

fn count(wish: &Wish, name: &str) -> usize {
    wish.headers.iter().filter(|(own, _)| own == name).count()
}

fn length(wish: &Wish) -> Result<Option<u64>, ()> {
    if count(wish, "transfer-encoding") > 0 || count(wish, "content-length") > 1 {
        return Err(());
    }
    match first(wish, "content-length") {
        None => Ok(None),
        Some(text) => {
            let digits = (1..=18).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| text.parse().ok()).ok_or(())
        }
    }
}

pub fn gate(wish: &Wish, keys: &Keys) -> Option<u16> {
    let site = first(wish, "sec-fetch-site");
    let visit = wish.method == "GET"
        && first(wish, "sec-fetch-mode") == Some("navigate")
        && first(wish, "sec-fetch-dest") == Some("document")
        && !wish.target.starts_with("/api");
    let origin = first(wish, "origin");
    if wish.minor != 1 || count(wish, "host") != 1 {
        Some(400)
    } else if first(wish, "host") != Some(keys.host.as_str()) {
        Some(421)
    } else if !matches!(wish.method, "GET" | "POST") {
        Some(405)
    } else if wish.target.contains('?')
        || !wish.target.starts_with('/')
        || wish.target.contains("..")
        || wish.target.contains('\\')
        || count(wish, "origin") > 1
    {
        Some(400)
    } else if origin.is_some_and(|origin| origin != keys.origin)
        || origin.is_none() && (wish.method == "POST" || wish.target == "/api/session")
        || site.is_some_and(|site| !matches!(site, "same-origin" | "none") && !visit)
    {
        Some(403)
    } else {
        None
    }
}

fn media(wish: &Wish) -> Option<String> {
    let value = first(wish, "content-type")?;
    Some(value.split(';').next()?.trim().to_ascii_lowercase())
}

fn named(name: &str) -> bool {
    let raw = name.as_bytes();
    (1..=64).contains(&raw.len())
        && raw[0].is_ascii_alphanumeric()
        && raw
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
        && !name.contains("..")
}

pub fn room(role: &str) -> Option<u64> {
    let parts: Vec<&str> = role.split('/').collect();
    match parts.as_slice() {
        ["flasher"] => Some(16 << 20),
        ["uboot" | "uboot_a" | "uboot_b"] => Some(4 * 258_048),
        ["approved"] => Some(16 << 10),
        ["package", "SHA256SUMS"] => Some(1 << 20),
        ["package", version, file] if named(version) && named(file) => Some(508 * 258_048),
        ["public", name] if named(name) => Some(256),
        ["stage", name] if named(name) => Some(64 << 10),
        _ => None,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Told {
    pub status: u16,
    pub token: bool,
    pub page: Option<&'static [u8]>,
}

pub struct Door {
    pub code: Option<String>,
    pub verdict: u8,
}

pub fn told(wish: &Wish, keys: &Keys, door: &mut Door) -> Told {
    let plain = |status| Told {
        status,
        ..Told::default()
    };
    if let Some(status) = gate(wish, keys) {
        return plain(status);
    }
    if count(wish, "expect") > 0 {
        return plain(417);
    }
    let sized = length(wish);
    match (wish.method, wish.target.as_str()) {
        ("POST", "/api/token") => {
            if media(wish).as_deref() != Some("application/json") {
                return plain(415);
            }
            let Ok(Some(size)) = sized else {
                return plain(411);
            };
            if size > 1024 {
                return plain(413);
            }
            let Some(sent) = wish.body.get(..size as usize) else {
                return plain(408);
            };
            let value: Option<Value> = serde_json::from_slice(sent).ok();
            let Some(code) = value.as_ref().and_then(|v| v.get("code")?.as_str()) else {
                return plain(400);
            };
            let good = door.code.take().is_some_and(|own| own == code);
            Told {
                status: if good { 200 } else { 403 },
                token: good,
                ..Told::default()
            }
        }
        ("POST", "/api/file") => {
            let bearer = first(wish, "authorization").and_then(|v| v.strip_prefix("Bearer "));
            let Some(bearer) = bearer else {
                return plain(401);
            };
            if bearer.trim() != keys.token {
                return plain(403);
            }
            if media(wish).as_deref() != Some("application/octet-stream") {
                return plain(415);
            }
            let Ok(Some(size)) = sized else {
                return plain(411);
            };
            if count(wish, "x-opendot-role") != 1 {
                return plain(400);
            }
            let role = first(wish, "x-opendot-role").unwrap_or("");
            let Some(limit) = room(role) else {
                return plain(400);
            };
            if size == 0 {
                return plain(400);
            }
            if size > limit {
                return plain(413);
            }
            plain(409)
        }
        ("GET", "/api/session") => {
            let upgrade =
                first(wish, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
            let joined = first(wish, "connection").is_some_and(|value| {
                value
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("upgrade"))
            });
            if !upgrade || !joined {
                plain(426)
            } else if first(wish, "sec-websocket-version") != Some("13")
                || count(wish, "sec-websocket-version") != 1
                || count(wish, "sec-websocket-key") != 1
                || first(wish, "sec-websocket-key") != Some(SOCKET_KEY)
            {
                plain(400)
            } else {
                plain(101)
            }
        }
        (_, "/api/token" | "/api/file" | "/api/session") => plain(405),
        (_, path) if path == "/api" || path.starts_with("/api/") => plain(404),
        ("GET", path) => {
            if !matches!(sized, Ok(None | Some(0))) {
                return plain(400);
            }
            let page = match path {
                "/" | "/index.html" => Some(INDEX),
                "/app.js" => Some(SCRIPT),
                _ => None,
            };
            Told {
                status: if page.is_some() { 200 } else { 404 },
                page,
                ..Told::default()
            }
        }
        _ => plain(405),
    }
}

pub fn request(data: &[u8]) {
    let mut source = Source::new(data);
    let port = 1024 + source.u16() % 60000;
    let keys = Keys {
        port,
        host: format!("127.0.0.1:{port}"),
        origin: format!("http://127.0.0.1:{port}"),
        token: "t".repeat(43),
        code: "c".repeat(43),
    };
    let wish = wish(&mut source, &keys);
    let request = Request {
        method: wish.method.to_owned(),
        target: wish.target.clone(),
        minor: wish.minor,
        headers: wish.headers.clone(),
    };
    let rules = Rules::new(port);
    let upgrade = wish.target == "/api/session";
    let found = rules
        .check(&request, upgrade)
        .err()
        .map(|reject| reject.status);
    assert_eq!(found, gate(&wish, &keys), "{} {}", wish.method, wish.target);
    if found.is_none() {
        assert!(rules.check(&request, true).is_ok() || request.header("origin").is_none());
        assert_eq!(request.header("host"), Some(keys.host.as_str()));
        assert!(
            request
                .header("origin")
                .is_none_or(|origin| origin == keys.origin)
        );
    }
    assert_eq!(request.content_length().map_err(drop), length(&wish));
    let role = String::from_utf8_lossy(source.block()).into_owned();
    for role in [role.as_str(), source.pick(&ROLES)] {
        assert_eq!(role_limit(role), room(role), "{role:?}");
    }
    let (left, right) = (source.block(), source.block());
    assert_eq!(constant_eq(left, right), left == right);
    assert!(constant_eq(left, left));
}

pub struct Benches {
    list: Vec<Bench>,
    next: usize,
}

impl Benches {
    pub const fn new() -> Benches {
        Benches {
            list: Vec::new(),
            next: 0,
        }
    }

    pub fn next(&mut self) -> &Bench {
        if self.list.is_empty() {
            self.list = (0..4).map(|_| Bench::start()).collect();
        }
        self.next = (self.next + 1) % self.list.len();
        &self.list[self.next]
    }
}

static HTTP: Mutex<Benches> = Mutex::new(Benches::new());

pub fn http(data: &[u8]) {
    let mut guard = HTTP.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let bench = guard.next();
    let mut source = Source::new(data);
    let keys = bench.keys();
    let mut door = Door {
        code: Some(keys.code.clone()),
        verdict: source.byte(),
    };
    {
        let mut seen = bench.fake.seen();
        seen.files.clear();
        seen.acts.clear();
        seen.verdict = door.verdict;
    }
    if source.byte() < 32 {
        let mut sent = Vec::new();
        let mut used = [false; 3];
        while !source.is_empty() {
            match source.byte() {
                0 => {
                    let at = source.below(3);
                    used[at] = true;
                    sent.extend_from_slice([&keys.host, &keys.origin, &keys.token][at].as_bytes());
                }
                1 => sent.extend_from_slice(b"\r\n"),
                2 => sent.extend_from_slice(source.pick(&NAMES).as_bytes()),
                3 => sent.extend_from_slice(source.pick(&TARGETS).as_bytes()),
                4 => sent.extend_from_slice(b"POST /api/file HTTP/1.1\r\n"),
                5 => sent.extend_from_slice(b"Authorization: Bearer "),
                other => sent.push(other),
            }
        }
        let reply = exchange(keys.port, &sent);
        assert_eq!(reply.is_empty(), sent.is_empty());
        if !sent.is_empty() {
            let (status, body) = split(&reply).expect("a reply is not HTTP");
            assert!(status == 101 || (200..=431).contains(&status), "{status}");
            assert!(!String::from_utf8_lossy(body).contains(&keys.token));
        }
        let seen = bench.fake.seen();
        assert!(seen.acts.is_empty());
        assert!(
            seen.files.is_empty() || used == [true; 3],
            "an upload without the keys"
        );
        return;
    }
    for _ in 0..1 + source.below(3) {
        let wish = wish(&mut source, &keys);
        let sent = wire(&mut source, &wish);
        let want = told(&wish, &keys, &mut door);
        let reply = exchange(keys.port, &sent);
        let (status, body) = split(&reply).expect("a reply is not HTTP");
        let text = String::from_utf8_lossy(&sent[..sent.len() - wish.body.len()]).into_owned();
        assert_eq!(status, want.status, "{text}");
        let seen = bench.fake.seen();
        assert!(seen.files.is_empty() && seen.acts.is_empty(), "{text}");
        drop(seen);
        let shown = String::from_utf8_lossy(body);
        assert_eq!(shown.contains(&keys.token), want.token, "{text}");
        if want.token {
            let value: Value = serde_json::from_slice(body).unwrap();
            assert_eq!(value["token"].as_str(), Some(keys.token.as_str()));
        }
        if let Some(page) = want.page {
            assert_eq!(body, page);
        }
        if status >= 400 {
            let value: Value = serde_json::from_slice(body).unwrap();
            assert!(value["error"]["code"].is_string() && value["error"]["text"].is_string());
        }
    }
}
