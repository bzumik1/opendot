use super::security::constant_eq;
use super::{Job, Shared, Slot};
use crate::api::{Action, Stop};
use serde_json::{Value, json};
use std::io;
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, Role, WebSocket, WebSocketConfig};
use tungstenite::{Error, Message};

pub enum Out {
    Result {
        id: u64,
        outcome: Result<Option<String>, Stop>,
    },
    Wifi {
        id: u64,
        state: String,
    },
}

const MESSAGE_LIMIT: usize = 64 * 1024;

fn quiet(error: &Error) -> bool {
    matches!(error, Error::Io(inner) if matches!(inner.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted))
}

fn close(ws: &mut WebSocket<TcpStream>, code: u16, reason: &str) {
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: reason.into(),
    };
    let _ = ws.close(Some(frame));
    let _ = ws.flush();
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        match ws.read() {
            Err(error) if quiet(&error) => {}
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = ws.get_mut().shutdown(Shutdown::Both);
}

fn authenticate(shared: &Shared, ws: &mut WebSocket<TcpStream>) -> bool {
    let deadline = Instant::now() + shared.limits.auth_time;
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return false;
        }
        if Instant::now() >= deadline {
            close(ws, 4401, "No token arrived in time.");
            return false;
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                let value: Option<Value> = if text.len() <= 1024 {
                    serde_json::from_str(text.as_str()).ok()
                } else {
                    None
                };
                let good = value.is_some_and(|value| {
                    value.get("type").and_then(Value::as_str) == Some("auth")
                        && value
                            .get("token")
                            .and_then(Value::as_str)
                            .is_some_and(|token| {
                                constant_eq(token.as_bytes(), shared.token.as_bytes())
                            })
                });
                if good {
                    return true;
                }
                close(ws, 4401, "The token is not valid.");
                return false;
            }
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            Ok(Message::Close(_)) => return false,
            Ok(_) => {
                close(ws, 4401, "The first message must be the token.");
                return false;
            }
            Err(error) if quiet(&error) => {}
            Err(_) => return false,
        }
    }
}

fn snapshot_text(shared: &Shared) -> String {
    let snapshot = shared.backend.snapshot();
    let mut value = serde_json::to_value(&snapshot).unwrap_or(Value::Null);
    if let Value::Object(map) = &mut value {
        map.insert("host".into(), json!("companion"));
        map.insert("unconfirmed".into(), json!([]));
    }
    json!({ "type": "snapshot", "snapshot": value }).to_string()
}

fn out_text(out: Out) -> String {
    match out {
        Out::Result {
            id,
            outcome: Ok(value),
        } => json!({ "type": "result", "id": id, "value": value }).to_string(),
        Out::Result {
            id,
            outcome: Err(stop),
        } => {
            json!({ "type": "result", "id": id, "error": { "code": stop.code, "text": stop.text } })
                .to_string()
        }
        Out::Wifi { id, state } => json!({ "type": "wifi", "id": id, "state": state }).to_string(),
    }
}

fn reject(tx: &Sender<Out>, id: u64, code: &str, text: &str) {
    let _ = tx.send(Out::Result {
        id,
        outcome: Err(Stop::new(code, text)),
    });
}

fn handle(shared: &Arc<Shared>, tx: &Sender<Out>, text: &str) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let Some(id) = value.get("id").and_then(Value::as_u64) else {
        return;
    };
    match value.get("type").and_then(Value::as_str) {
        Some("act") => {
            let Some(raw) = value.get("action") else {
                return reject(tx, id, "E_ARGS", "The action is missing.");
            };
            match serde_json::from_value::<Action>(raw.clone()) {
                Ok(action) => {
                    let job = Job {
                        id,
                        action,
                        reply: tx.clone(),
                    };
                    let sent = match shared.jobs.lock() {
                        Ok(jobs) => jobs.as_ref().is_some_and(|queue| queue.send(job).is_ok()),
                        Err(_) => false,
                    };
                    if !sent {
                        reject(tx, id, "E_STATE", "The program is stopping.");
                    }
                }
                Err(_) => reject(tx, id, "E_ARGS", "The action is not valid."),
            }
        }
        Some("wifi") => wifi(shared, tx, id, &value),
        _ => reject(tx, id, "E_ARGS", "The message is not known."),
    }
}

fn wifi(shared: &Arc<Shared>, tx: &Sender<Out>, id: u64, value: &Value) {
    let ssid = value.get("ssid").and_then(Value::as_str).unwrap_or("");
    let password = value.get("password").and_then(Value::as_str).unwrap_or("");
    if ssid.is_empty() || ssid.len() > 32 || password.len() > 64 {
        return reject(
            tx,
            id,
            "E_WIFI",
            "The Wi-Fi name must be 1 to 32 bytes and the password at most 64.",
        );
    }
    let Some(provider) = shared.wifi.clone() else {
        return reject(
            tx,
            id,
            "E_WIFI",
            "This build cannot set up Wi-Fi by Bluetooth.",
        );
    };
    if shared.wifi_busy.swap(true, Ordering::SeqCst) {
        return reject(tx, id, "E_BUSY", "A Wi-Fi setup is already running.");
    }
    let (ssid, password) = (ssid.to_owned(), password.to_owned());
    let (tx, shared) = (tx.clone(), Arc::clone(shared));
    let spawned = thread::Builder::new().name("wifi".into()).spawn({
        let (tx, shared) = (tx.clone(), Arc::clone(&shared));
        move || {
            let mut on_state = |state: &str| {
                let _ = tx.send(Out::Wifi {
                    id,
                    state: state.to_owned(),
                });
            };
            let outcome = provider
                .provision(&ssid, &password, &mut on_state)
                .map(|()| None);
            shared.wifi_busy.store(false, Ordering::SeqCst);
            let _ = tx.send(Out::Result { id, outcome });
        }
    });
    if spawned.is_err() {
        shared.wifi_busy.store(false, Ordering::SeqCst);
        reject(&tx, id, "E_WIFI", "The Wi-Fi setup could not be started.");
    }
}

pub(super) fn session(shared: &Arc<Shared>, stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(shared.limits.poll));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let config = WebSocketConfig::default()
        .max_message_size(Some(MESSAGE_LIMIT))
        .max_frame_size(Some(MESSAGE_LIMIT));
    let mut ws = WebSocket::from_raw_socket(stream, Role::Server, Some(config));
    if !authenticate(shared, &mut ws) {
        let _ = ws.get_mut().shutdown(Shutdown::Both);
        return;
    }
    let slot = Slot::new();
    if let Ok(mut current) = shared.client.lock()
        && let Some(old) = current.replace(Arc::clone(&slot))
    {
        old.end();
    }
    let (tx, rx): (Sender<Out>, Receiver<Out>) = mpsc::channel();
    let page = json!({ "type": "page", "id": slot.page }).to_string();
    if ws.send(Message::text(page)).is_ok() {
        run(shared, &mut ws, &slot, &tx, &rx);
    }
    slot.end();
    if let Ok(mut current) = shared.client.lock()
        && current
            .as_ref()
            .is_some_and(|held| Arc::ptr_eq(held, &slot))
    {
        current.take();
    }
}

fn run(
    shared: &Arc<Shared>,
    ws: &mut WebSocket<TcpStream>,
    slot: &Arc<Slot>,
    tx: &Sender<Out>,
    rx: &Receiver<Out>,
) {
    let mut seen = shared.backend.wait(0, Duration::ZERO);
    if ws.send(Message::text(snapshot_text(shared))).is_err() {
        return;
    }
    let mut last = Instant::now();
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return close(ws, 1001, "The program is stopping.");
        }
        if slot.kicked.load(Ordering::SeqCst) {
            return close(ws, 4409, "Another page took over the session.");
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                let _held = slot.uploads.read();
                if slot.kicked.load(Ordering::SeqCst) {
                    continue;
                }
                handle(shared, tx, text.as_str());
            }
            Ok(Message::Binary(_)) => return close(ws, 1003, "Only text messages are accepted."),
            Ok(Message::Close(_)) => {
                let _ = ws.flush();
                let _ = ws.get_mut().shutdown(Shutdown::Both);
                return;
            }
            Ok(_) => {}
            Err(error) if quiet(&error) => {}
            Err(_) => return,
        }
        match ws.flush() {
            Err(error)
                if !quiet(&error)
                    && !matches!(error, Error::ConnectionClosed | Error::AlreadyClosed) =>
            {
                return;
            }
            _ => {}
        }
        while let Ok(out) = rx.try_recv() {
            if matches!(out, Out::Result { .. }) {
                let now = shared.backend.wait(seen, Duration::ZERO);
                if now != seen {
                    seen = now;
                    last = Instant::now();
                    if ws.send(Message::text(snapshot_text(shared))).is_err() {
                        return;
                    }
                }
            }
            if ws.send(Message::text(out_text(out))).is_err() {
                return;
            }
        }
        if last.elapsed() >= shared.limits.snapshot_gap {
            let now = shared.backend.wait(seen, Duration::ZERO);
            if now != seen {
                seen = now;
                last = Instant::now();
                if ws.send(Message::text(snapshot_text(shared))).is_err() {
                    return;
                }
            }
        }
    }
}
