use super::messages::{made, model, sound, word};
use super::server::{Benches, Keys, SOCKET_KEY, Upload, connect, exchange, split};
use crate::source::Source;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MARK: u64 = 1 << 40;
const LAST: u64 = MARK + 1;

#[derive(Debug)]
enum Piece {
    Text(String),
    Skip,
    Dead,
}

fn frame(out: &mut Vec<u8>, head: u8, payload: &[u8], mask: Option<[u8; 4]>, wide: usize) {
    out.push(head);
    let masked = if mask.is_some() { 0x80 } else { 0 };
    match (payload.len(), wide) {
        (length @ 0..126, 0) => out.push(masked | length as u8),
        (length @ 0..65536, 0 | 1) => {
            out.push(masked | 126);
            out.extend_from_slice(&(length as u16).to_be_bytes());
        }
        (length, _) => {
            out.push(masked | 127);
            out.extend_from_slice(&(length as u64).to_be_bytes());
        }
    }
    match mask {
        Some(mask) => {
            out.extend_from_slice(&mask);
            out.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(at, byte)| byte ^ mask[at % 4]),
            );
        }
        None => out.extend_from_slice(payload),
    }
}

fn talk(source: &mut Source, keys: &Keys) -> String {
    let id = match source.byte() % 10 {
        0 => json!(-1),
        1 => json!("3"),
        2 => json!(1.5),
        3 => Value::Null,
        _ => json!(source.below(6)),
    };
    let token = &keys.token;
    let value = match source.byte() % 16 {
        0 => json!({"type": "auth", "token": token}),
        1 => json!({"type": "auth", "token": token[..42]}),
        2 => json!({"type": "auth", "token": token, "pad": "x".repeat(1000)}),
        3 => json!({"token": token}),
        4 => json!([{"type": "auth", "token": token}]),
        5 => json!({"type": "auth", "token": [token]}),
        6 => json!({"type": "act", "id": id}),
        7 => json!({
            "type": "wifi",
            "id": id,
            "ssid": "s".repeat(source.pick(&[0, 1, 32, 33])),
            "password": "p".repeat(source.pick(&[0, 64, 65])),
        }),
        8 => json!({"type": "wifi", "id": id, "ssid": 5, "password": "p"}),
        9 => json!({"type": word(source), "id": id, "action": {"type": "reveal"}}),
        10 => return source.text(&["act", "auth", "id", "type", " ", "0", "reveal"]),
        11 | 12 => json!({"type": "act", "id": id, "action": made(source)}),
        _ => json!({"type": "act", "id": id, "action": sound(source)}),
    };
    value.to_string()
}

fn pieces(source: &mut Source, keys: &Keys, out: &mut Vec<u8>) -> Vec<(Piece, usize)> {
    let mut list = Vec::new();
    if source.byte() >= 64 {
        let text = json!({"type": "auth", "token": keys.token}).to_string();
        frame(out, 0x81, text.as_bytes(), Some(source.array()), 0);
        list.push((Piece::Text(text), out.len()));
    }
    for _ in 0..source.below(8) {
        let mask = Some(source.array::<4>());
        let piece = match source.byte() % 32 {
            0 => {
                let block = source.block();
                frame(out, 0x89, block, mask, 0);
                if block.len() > 125 {
                    Piece::Dead
                } else {
                    Piece::Skip
                }
            }
            1 => {
                let block = source.block();
                frame(out, 0x8a, block, mask, 0);
                if block.len() > 125 {
                    Piece::Dead
                } else {
                    Piece::Skip
                }
            }
            2 => {
                frame(out, 0x82, source.block(), mask, 0);
                Piece::Dead
            }
            3 => {
                frame(out, 0x88, &[0x03, 0xe8, b'b', b'y', b'e'], mask, 0);
                Piece::Dead
            }
            4 => {
                frame(out, 0x88, &[], mask, 0);
                Piece::Dead
            }
            5 => {
                frame(out, 0x81, talk(source, keys).as_bytes(), None, 0);
                Piece::Dead
            }
            6 => {
                let bit = source.pick(&[0x40, 0x20, 0x10]);
                frame(out, 0x81 | bit, talk(source, keys).as_bytes(), mask, 0);
                Piece::Dead
            }
            7 => {
                let code = source.pick(&[0x83, 0x87, 0x8b, 0x8f]);
                frame(out, code, source.block(), mask, 0);
                Piece::Dead
            }
            8 => {
                frame(out, 0x81, &[b'{', 0xff, 0xfe, b'}'], mask, 0);
                Piece::Dead
            }
            9 => {
                frame(out, 0x80, talk(source, keys).as_bytes(), mask, 0);
                Piece::Dead
            }
            10 => {
                frame(out, 0x89, &[7; 126], mask, 0);
                Piece::Dead
            }
            11 => {
                frame(out, 0x09, source.block(), mask, 0);
                Piece::Dead
            }
            12 | 13 => {
                let text = talk(source, keys);
                let raw = text.as_bytes();
                let cut = source.below(raw.len() + 1);
                frame(out, 0x01, &raw[..cut], mask, 0);
                if source.bool() {
                    frame(out, 0x89, b"between", mask, 0);
                }
                let next = cut + source.below(raw.len() - cut + 1);
                if source.bool() {
                    frame(out, 0x00, &raw[cut..next], mask, 0);
                    frame(out, 0x80, &raw[next..], mask, 0);
                } else {
                    frame(out, 0x80, &raw[cut..], mask, 0);
                }
                Piece::Text(text)
            }
            14 => {
                frame(out, 0x01, b"{", mask, 0);
                frame(out, 0x81, talk(source, keys).as_bytes(), mask, 0);
                Piece::Dead
            }
            15 => {
                let text = talk(source, keys);
                frame(out, 0x81, text.as_bytes(), mask, 1 + source.below(2));
                Piece::Text(text)
            }
            16 => {
                let at = "x".repeat(source.pick(&[60_000, 65_400]));
                let text = json!({"type": "act", "id": 2, "action": {"type": "back", "at": at}});
                let text = text.to_string();
                frame(out, 0x81, text.as_bytes(), mask, 0);
                Piece::Text(text)
            }
            17 => {
                let at = "x".repeat(source.pick(&[65_536, 70_000]));
                let text = json!({"type": "act", "id": 2, "action": {"type": "back", "at": at}});
                frame(out, 0x81, text.to_string().as_bytes(), mask, 0);
                Piece::Dead
            }
            18 => {
                let at = "x".repeat(40_000);
                let text = json!({"type": "act", "id": 2, "action": {"type": "back", "at": at}});
                let text = text.to_string();
                let (first, second) = text.as_bytes().split_at(30_000);
                frame(out, 0x01, first, mask, 0);
                frame(out, 0x00, first, mask, 0);
                frame(out, 0x80, second, mask, 0);
                Piece::Dead
            }
            _ => {
                let text = talk(source, keys);
                frame(out, 0x81, text.as_bytes(), mask, 0);
                Piece::Text(text)
            }
        };
        list.push((piece, out.len()));
    }
    list
}

#[derive(Default)]
struct Wanted {
    admitted: bool,
    alive: bool,
    acts: Vec<Value>,
    wifi: bool,
    results: BTreeMap<u64, BTreeSet<&'static str>>,
}

fn admits(text: &str, keys: &Keys) -> bool {
    let value: Option<Value> = serde_json::from_str(text).ok();
    text.len() <= 1024
        && value.is_some_and(|value| {
            value.get("type").and_then(Value::as_str) == Some("auth")
                && value.get("token").and_then(Value::as_str) == Some(keys.token.as_str())
        })
}

fn handle(wanted: &mut Wanted, text: &str) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let Some(id) = value.get("id").and_then(Value::as_u64) else {
        return;
    };
    let kinds = wanted.results.entry(id).or_default();
    match value.get("type").and_then(Value::as_str) {
        Some("act") => match value.get("action").and_then(model) {
            Some(action) => {
                kinds.insert(match action["type"].as_str() {
                    Some("reveal") => "shown",
                    Some("boot") => "E_STATE",
                    _ => "null",
                });
                if action["type"] == "simple" {
                    kinds.insert("E_BUSY");
                }
                wanted.acts.push(action);
            }
            None => drop(kinds.insert("E_ARGS")),
        },
        Some("wifi") => {
            let ssid = value.get("ssid").and_then(Value::as_str).unwrap_or("");
            let password = value.get("password").and_then(Value::as_str).unwrap_or("");
            if ssid.is_empty() || ssid.len() > 32 || password.len() > 64 {
                kinds.insert("E_WIFI");
            } else {
                wanted.wifi = true;
                kinds.insert("null");
                kinds.insert("E_BUSY");
            }
        }
        _ => drop(kinds.insert("E_ARGS")),
    }
}

fn wanted(list: &[(Piece, usize)], sent: usize, keys: &Keys) -> Wanted {
    let mut wanted = Wanted {
        alive: true,
        ..Wanted::default()
    };
    for (piece, end) in list {
        if *end > sent {
            wanted.alive = false;
            break;
        }
        match piece {
            Piece::Skip => {}
            Piece::Dead => {
                wanted.alive = false;
                break;
            }
            Piece::Text(text) if !wanted.admitted => {
                wanted.admitted = admits(text, keys);
                if !wanted.admitted {
                    wanted.alive = false;
                    break;
                }
            }
            Piece::Text(text) => handle(&mut wanted, text),
        }
    }
    wanted
}

struct Line {
    stream: TcpStream,
    held: Vec<u8>,
    ended: bool,
}

impl Line {
    fn open(keys: &Keys) -> Line {
        let mut stream = connect(keys.port);
        let _ = stream.set_nodelay(true);
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let head = format!(
            "GET /api/session HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {SOCKET_KEY}\r\n\r\n",
            keys.host, keys.origin
        );
        stream.write_all(head.as_bytes()).unwrap();
        let mut line = Line {
            stream,
            held: Vec::new(),
            ended: false,
        };
        let end = loop {
            if let Some(at) = line
                .held
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
            {
                break at + 4;
            }
            assert!(line.more(), "the upgrade was not answered");
        };
        let (status, _) = split(&line.held[..end]).unwrap();
        assert_eq!(status, 101);
        let head = String::from_utf8_lossy(&line.held[..end]).into_owned();
        assert!(head.contains("\r\nSec-WebSocket-Accept: "));
        line.held.drain(..end);
        line
    }

    fn more(&mut self) -> bool {
        let mut chunk = [0u8; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    self.held.extend_from_slice(&chunk[..count]);
                    return true;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    assert!(
                        !matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
                        "the server went silent"
                    );
                    break;
                }
            }
        }
        self.ended = true;
        false
    }

    fn next(&mut self) -> Option<(u8, Vec<u8>)> {
        loop {
            if let Some((used, found)) = parse(&self.held) {
                self.held.drain(..used);
                return Some(found);
            }
            if self.ended || !self.more() {
                return None;
            }
        }
    }

    fn send(&mut self, text: &str) {
        let mut out = Vec::new();
        frame(&mut out, 0x81, text.as_bytes(), Some([1, 2, 3, 4]), 0);
        let _ = self.stream.write_all(&out);
    }

    fn until(&mut self, id: u64, heard: &mut Vec<Value>) {
        loop {
            let (code, payload) = self.next().expect("an awaited result never came");
            if code == 1 {
                let value: Value = serde_json::from_slice(&payload).unwrap();
                let found = value["type"] == "result" && value["id"] == json!(id);
                heard.push(value);
                if found {
                    return;
                }
            }
        }
    }

    fn rest(&mut self, heard: &mut Vec<Value>) -> Option<u16> {
        let _ = self.stream.shutdown(Shutdown::Write);
        let mut closed = None;
        while let Some((code, payload)) = self.next() {
            match code {
                1 => heard.push(serde_json::from_slice(&payload).unwrap()),
                8 if payload.len() >= 2 => {
                    closed = Some(u16::from_be_bytes([payload[0], payload[1]]));
                }
                8..=10 => {}
                other => panic!("the server sent a frame of kind {other}"),
            }
        }
        closed
    }
}

fn page_of(heard: &[Value]) -> Option<String> {
    let pages: Vec<&Value> = heard
        .iter()
        .filter(|value| value["type"] == "page")
        .collect();
    assert!(pages.len() <= 1, "a page was named twice");
    let id = pages.first()?["id"].as_str().expect("a page without an id");
    assert!(
        id.len() == 43
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    );
    Some(id.to_owned())
}

fn upload(keys: &Keys, page: &str, role: &str, body: &[u8]) -> u16 {
    let head = format!(
        "POST /api/file HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/octet-stream\r\nX-Opendot-Role: {role}\r\nX-Opendot-Page: {page}\r\nContent-Length: {}\r\n\r\n",
        keys.host,
        keys.origin,
        keys.token,
        body.len()
    );
    let mut sent = head.into_bytes();
    sent.extend_from_slice(body);
    split(&exchange(keys.port, &sent))
        .expect("a reply is not HTTP")
        .0
}

fn parse(held: &[u8]) -> Option<(usize, (u8, Vec<u8>))> {
    let (&first, &second) = (held.first()?, held.get(1)?);
    assert_eq!(first & 0x70, 0, "the server set a reserved bit");
    assert_eq!(second & 0x80, 0, "the server masked a frame");
    assert_eq!(first & 0x80, 0x80, "the server split a message");
    let (start, length) = match second {
        126 => (
            4,
            usize::from(u16::from_be_bytes(held.get(2..4)?.try_into().ok()?)),
        ),
        127 => (
            10,
            u64::from_be_bytes(held.get(2..10)?.try_into().ok()?) as usize,
        ),
        short => (2, usize::from(short)),
    };
    let payload = held.get(start..start + length)?;
    Some((start + length, (first & 0x0f, payload.to_vec())))
}

fn outcome(value: &Value) -> &'static str {
    match (&value["value"], value["error"]["code"].as_str()) {
        (Value::Null, None) => "null",
        (Value::String(text), None) if text == "shown" => "shown",
        (_, Some("E_ARGS")) => "E_ARGS",
        (_, Some("E_STATE")) => "E_STATE",
        (_, Some("E_WIFI")) => "E_WIFI",
        (_, Some("E_BUSY")) => "E_BUSY",
        _ => panic!("an unknown result {value}"),
    }
}

fn acts_of(acts: &[Value], kinds: &[&str]) -> Vec<Value> {
    acts.iter()
        .filter(|act| {
            act["type"]
                .as_str()
                .is_some_and(|kind| kinds.contains(&kind))
        })
        .cloned()
        .collect()
}

fn others(acts: &[Value]) -> Vec<Value> {
    acts.iter()
        .filter(|act| !matches!(act["type"].as_str(), Some("reveal" | "language" | "simple")))
        .cloned()
        .collect()
}

fn same_acts(seen: &[Value], wanted: &[Value]) {
    assert_eq!(others(seen), others(wanted));
    let at_once = |acts: &[Value]| {
        let mut found: Vec<String> = acts_of(acts, &["reveal", "language"])
            .iter()
            .map(Value::to_string)
            .collect();
        found.sort();
        found
    };
    assert_eq!(at_once(seen), at_once(wanted));
    let mut left = acts_of(wanted, &["simple"]).into_iter();
    for act in acts_of(seen, &["simple"]) {
        assert!(left.any(|next| next == act), "{act} was not asked for");
    }
}

static BENCHES: Mutex<Benches> = Mutex::new(Benches::new());

pub fn socket(data: &[u8]) {
    let mut guard = BENCHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let bench = guard.next();
    let mut source = Source::new(data);
    let keys = bench.keys();
    {
        let mut seen = bench.fake.seen();
        for (ssid, password) in seen.wifi.drain(..) {
            assert!((1..=32).contains(&ssid.len()) && password.len() <= 64);
        }
        seen.acts.clear();
        assert!(seen.files.is_empty());
    }
    let mut sent = Vec::new();
    let list = pieces(&mut source, &keys, &mut sent);
    let kick = source.byte() < 64;
    if source.byte() < 32 {
        sent.truncate(source.below(sent.len() + 1));
    }
    let mut want = wanted(&list, sent.len(), &keys);
    let mut first = Line::open(&keys);
    let _ = first.stream.write_all(&sent);
    let mut heard = Vec::new();
    let mut second = None;
    let mut newer = None;
    let closed = if kick && want.alive && want.admitted {
        first.send(&json!({"type": "act", "id": MARK, "action": {"type": "unlink"}}).to_string());
        want.acts.push(json!({"type": "unlink"}));
        want.results.entry(MARK).or_default().insert("null");
        first.until(MARK, &mut heard);
        let mut other = Line::open(&keys);
        other.send(&json!({"type": "auth", "token": keys.token}).to_string());
        let (code, payload) = other.next().expect("the second page got no answer");
        let named: Value = serde_json::from_slice(&payload).unwrap();
        assert!(code == 1 && named["type"] == "page");
        let (code, payload) = other.next().expect("the second page got no snapshot");
        let shown: Value = serde_json::from_slice(&payload).unwrap();
        assert!(code == 1 && shown["type"] == "snapshot");
        newer = page_of(&[named]);
        second = Some(other);
        loop {
            let (code, payload) = first.next().expect("the first page was not told to leave");
            if code == 8 {
                assert_eq!(payload.get(..2), Some(&4409u16.to_be_bytes()[..]));
                break;
            }
            assert_eq!(code, 1);
            heard.push(serde_json::from_slice(&payload).unwrap());
        }
        first.send(&json!({"type": "act", "id": 5, "action": {"type": "boot"}}).to_string());
        first.rest(&mut heard);
        Some(4409)
    } else {
        first.rest(&mut heard)
    };
    if !want.admitted {
        assert!(
            heard.is_empty(),
            "a page without the token was told {heard:?}"
        );
        assert!(
            closed.is_none_or(|code| code == 4401 || code == 1000),
            "{closed:?}"
        );
    } else {
        assert_eq!(
            heard.first().map(|value| &value["type"]),
            Some(&json!("page"))
        );
        assert_eq!(
            heard.get(1).map(|value| &value["type"]),
            Some(&json!("snapshot"))
        );
    }
    for value in &heard {
        match value["type"].as_str() {
            Some("page") => {}
            Some("snapshot") => {
                assert_eq!(value["snapshot"]["host"], "companion");
                assert_eq!(value["snapshot"]["nonce"], "0011223344556677");
            }
            Some("wifi") => assert!(want.wifi && value["state"] == "provisioning"),
            Some("result") => {
                let id = value["id"].as_u64().expect("a result without a number");
                let kinds = want.results.get(&id).expect("a result nobody asked for");
                assert!(kinds.contains(outcome(value)), "{value} {kinds:?}");
            }
            _ => panic!("an unknown message {value}"),
        }
    }
    let mut last = match second {
        Some(line) => line,
        None => {
            let mut line = Line::open(&keys);
            line.send(&json!({"type": "auth", "token": keys.token}).to_string());
            line
        }
    };
    last.send(&json!({"type": "act", "id": LAST, "action": {"type": "unlink"}}).to_string());
    let mut told = Vec::new();
    last.until(LAST, &mut told);
    assert_eq!(told.last().map(outcome), Some("null"));
    want.acts.push(json!({"type": "unlink"}));
    let current = page_of(&told)
        .or(newer.clone())
        .expect("the page was not named");
    let stale = page_of(&heard);
    let verdict = source.byte();
    let role = source.pick(&["uboot_a", "uboot_b", "flasher", "stage/x"]);
    let mut body = source.block().to_vec();
    body.push(1);
    bench.fake.seen().verdict = verdict;
    let status = upload(&keys, &current, role, &body);
    assert_eq!(status, [204, 413, 409, 400][usize::from(verdict % 4)]);
    let mut wrong = current.clone();
    wrong.replace_range(..1, if current.starts_with('0') { "1" } else { "0" });
    let mut stray = vec![wrong];
    stray.extend(stale.filter(|page| *page != current));
    {
        let mut seen = bench.fake.seen();
        assert_eq!(
            std::mem::take(&mut seen.files),
            [Upload {
                role: role.to_owned(),
                size: body.len() as u64,
                data: body.clone(),
                whole: true,
            }]
        );
    }
    if source.byte() >= 192 {
        for page in stray {
            assert_eq!(upload(&keys, &page, role, &body), 409);
        }
        assert_eq!(upload(&keys, "", role, &body), 409);
    }
    assert!(bench.fake.seen().files.is_empty());
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        let seen = bench.fake.seen();
        if !want.wifi || !seen.wifi.is_empty() {
            same_acts(&seen.acts, &want.acts);
            assert!(want.wifi || seen.wifi.is_empty());
            break;
        }
        drop(seen);
        assert!(
            Instant::now() < until,
            "an accepted Wi-Fi request was dropped"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    last.rest(&mut told);
}
