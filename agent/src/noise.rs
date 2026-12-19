use crate::api::Mac;
use base64::{Engine, engine::general_purpose::STANDARD};
use snow::{HandshakeState, TransportState};
use std::{
    fmt, fs,
    io::{self, ErrorKind, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

pub const PREAMBLE: u8 = 0x01;
const PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";
const PROLOGUE: &[u8] = b"NoiseAPIInit\x00\x00";
const PROTOCOL_NOISE: u8 = 0x01;
const HANDSHAKE_OK: u8 = 0x00;
const HANDSHAKE_REJECT: u8 = 0x01;
pub const MAX_HANDSHAKE_FRAME: usize = 128;
const KEY_REFUSED: &str = "Handshake MAC failure";
const TAG_LEN: usize = 16;
const DATA_HEADER_LEN: usize = 4;
const MAX_KEY_FILE: u64 = 256;

pub struct NoiseKey([u8; 32]);

impl fmt::Debug for NoiseKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NoiseKey(..)")
    }
}

fn open_without_blocking(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

fn same_regular_file(opened: &fs::Metadata, checked: &fs::Metadata) -> bool {
    opened.is_file() && opened.ino() == checked.ino() && opened.dev() == checked.dev()
}

impl NoiseKey {
    pub fn load(path: &Path, mac: &Mac) -> Result<Self, String> {
        let shown = path.display();
        let link = fs::symlink_metadata(path)
            .map_err(|e| format!("cannot read key file {shown}: {}", e.kind()))?;
        if link.file_type().is_symlink() {
            return Err(format!("key file {shown} is a symbolic link"));
        }
        if !link.is_file() {
            return Err(format!("key file {shown} is not a regular file"));
        }
        let file = open_without_blocking(path)
            .map_err(|e| format!("cannot read key file {shown}: {}", e.kind()))?;
        let metadata = file
            .metadata()
            .map_err(|e| format!("cannot read key file {shown}: {}", e.kind()))?;
        if !same_regular_file(&metadata, &link) {
            return Err(format!("key file {shown} is not a regular file"));
        }
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(format!(
                "key file {shown} is readable by group or others: chmod 600 it"
            ));
        }
        if metadata.len() > MAX_KEY_FILE {
            return Err(format!("key file {shown} is too large"));
        }
        let mut text = String::new();
        file.take(MAX_KEY_FILE)
            .read_to_string(&mut text)
            .map_err(|_| format!("key file {shown} is not valid text"))?;
        Self::parse(&text, mac).map_err(|reason| format!("key file {shown}: {reason}"))
    }

    pub fn parse(text: &str, mac: &Mac) -> Result<Self, &'static str> {
        let mut lines = text.lines().filter(|line| !line.trim().is_empty());
        let line = lines.next().ok_or("empty")?;
        if lines.next().is_some() {
            return Err("expected one line: MAC address and base64 key");
        }
        let mut fields = line.split_whitespace();
        let (Some(owner), Some(key), None) = (fields.next(), fields.next(), fields.next()) else {
            return Err("expected one line: MAC address and base64 key");
        };
        let owner = Mac::parse(owner).ok_or("invalid MAC address")?;
        if owner != *mac {
            return Err("the key belongs to a different device");
        }
        let bytes = STANDARD
            .decode(key)
            .map_err(|_| "the key is not valid base64")?;
        let key: [u8; 32] = bytes.try_into().map_err(|_| "the key must be 32 bytes")?;
        if key == [0; 32] {
            return Err("the all-zero key is not allowed");
        }
        Ok(Self(key))
    }
}

enum State {
    ClientHello,
    Handshake(Box<HandshakeState>),
    Ready(Box<TransportState>),
}

pub struct Session<'a> {
    key: &'a NoiseKey,
    hello: Vec<u8>,
    state: State,
}

pub enum Step {
    Reply(Vec<u8>),
    Message(u32, Vec<u8>),
}

pub fn encode_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 3);
    out.push(PREAMBLE);
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn reject_frame(reason: &str) -> Vec<u8> {
    let mut payload = vec![HANDSHAKE_REJECT];
    payload.extend_from_slice(reason.as_bytes());
    encode_frame(&payload)
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}

pub enum BadFrame {
    Indicator,
    TooLarge,
}

pub fn split_frame(buffer: &mut Vec<u8>, limit: usize) -> Result<Option<Vec<u8>>, BadFrame> {
    let Some(&first) = buffer.first() else {
        return Ok(None);
    };
    if first != PREAMBLE {
        return Err(BadFrame::Indicator);
    }
    if buffer.len() < 3 {
        return Ok(None);
    }
    let length = usize::from(u16::from_be_bytes([buffer[1], buffer[2]]));
    if length > limit {
        return Err(BadFrame::TooLarge);
    }
    if buffer.len() < 3 + length {
        return Ok(None);
    }
    let frame = buffer[3..3 + length].to_vec();
    buffer.drain(..3 + length);
    Ok(Some(frame))
}

pub fn server_hello(name: &str, mac: &Mac) -> Vec<u8> {
    let mut hello = vec![PROTOCOL_NOISE];
    hello.extend_from_slice(name.as_bytes());
    hello.push(0);
    hello.extend_from_slice(mac.compact().as_bytes());
    hello.push(0);
    hello
}

pub struct Initiator<'a> {
    key: &'a NoiseKey,
    handshake: Box<HandshakeState>,
}

impl<'a> Initiator<'a> {
    pub fn new(key: &'a NoiseKey) -> io::Result<(Self, Vec<u8>)> {
        let mut handshake = snow::Builder::new(PATTERN.parse().expect("valid Noise pattern"))
            .psk(0, &key.0)
            .and_then(|builder| builder.prologue(PROLOGUE))
            .and_then(|builder| builder.build_initiator())
            .map_err(|_| invalid("cannot start the handshake"))?;
        let mut message = [0u8; MAX_HANDSHAKE_FRAME];
        message[0] = HANDSHAKE_OK;
        let written = handshake
            .write_message(&[], &mut message[1..])
            .map_err(|_| invalid("cannot start the handshake"))?;
        let mut opening = encode_frame(&[]);
        opening.extend_from_slice(&encode_frame(&message[..=written]));
        let initiator = Self {
            key,
            handshake: Box::new(handshake),
        };
        Ok((initiator, opening))
    }

    pub fn finish(mut self, reply: &[u8]) -> io::Result<Session<'a>> {
        let message = match reply.split_first() {
            Some((&HANDSHAKE_OK, message)) => message,
            Some((&HANDSHAKE_REJECT, reason)) if reason == KEY_REFUSED.as_bytes() => {
                return Err(invalid("the server uses a different key"));
            }
            _ => return Err(invalid("the server refused the handshake")),
        };
        let mut payload = [0u8; MAX_HANDSHAKE_FRAME];
        match self.handshake.read_message(message, &mut payload) {
            Ok(0) => {}
            Err(snow::Error::Decrypt) => {
                return Err(invalid("the server did not prove that it has the key"));
            }
            _ => return Err(invalid("malformed handshake reply")),
        }
        let transport = self
            .handshake
            .into_transport_mode()
            .map_err(|_| invalid("cannot finish the handshake"))?;
        Ok(Session {
            key: self.key,
            hello: Vec::new(),
            state: State::Ready(Box::new(transport)),
        })
    }
}

pub struct Rejected {
    pub reply: Vec<u8>,
    pub reason: &'static str,
}

fn handshake_reject(reason: &str, log: &'static str) -> Rejected {
    Rejected {
        reply: reject_frame(reason),
        reason: log,
    }
}

impl<'a> Session<'a> {
    pub fn new(key: &'a NoiseKey, name: &str, mac: &Mac) -> Self {
        Self {
            key,
            hello: encode_frame(&server_hello(name, mac)),
            state: State::ClientHello,
        }
    }

    pub fn ready(&self) -> bool {
        matches!(self.state, State::Ready(_))
    }

    pub fn limit(&self, max_payload: usize) -> usize {
        if self.ready() {
            max_payload + DATA_HEADER_LEN + TAG_LEN
        } else {
            MAX_HANDSHAKE_FRAME
        }
    }

    pub fn take_frame(
        &self,
        buffer: &mut Vec<u8>,
        max_payload: usize,
    ) -> Result<Option<Vec<u8>>, Rejected> {
        split_frame(buffer, self.limit(max_payload)).map_err(|bad| match bad {
            BadFrame::Indicator => {
                self.reject("Bad indicator byte", "client did not use encryption")
            }
            BadFrame::TooLarge => self.reject("Bad handshake packet len", "frame too large"),
        })
    }

    fn reject(&self, reason: &'static str, log: &'static str) -> Rejected {
        if self.ready() {
            Rejected {
                reply: Vec::new(),
                reason: log,
            }
        } else {
            handshake_reject(reason, log)
        }
    }

    pub fn step(&mut self, frame: &[u8]) -> Result<Step, Rejected> {
        match &mut self.state {
            State::ClientHello => {
                let handshake = snow::Builder::new(PATTERN.parse().expect("valid Noise pattern"))
                    .psk(0, &self.key.0)
                    .and_then(|builder| builder.prologue(PROLOGUE))
                    .and_then(|builder| builder.build_responder())
                    .map_err(|_| {
                        handshake_reject("Handshake error", "cannot start the handshake")
                    })?;
                self.state = State::Handshake(Box::new(handshake));
                Ok(Step::Reply(self.hello.clone()))
            }
            State::Handshake(handshake) => {
                let Some((&status, message)) = frame.split_first() else {
                    return Err(handshake_reject(
                        "Empty handshake message",
                        "empty handshake",
                    ));
                };
                if status != HANDSHAKE_OK {
                    return Err(handshake_reject(
                        "Bad handshake error byte",
                        "bad handshake",
                    ));
                }
                let mut scratch = [0u8; MAX_HANDSHAKE_FRAME];
                if let Err(error) = handshake.read_message(message, &mut scratch) {
                    return Err(if error == snow::Error::Decrypt {
                        handshake_reject(KEY_REFUSED, "wrong encryption key")
                    } else {
                        handshake_reject("Handshake error", "bad handshake")
                    });
                }
                let mut reply = [0u8; MAX_HANDSHAKE_FRAME];
                reply[0] = HANDSHAKE_OK;
                let written = handshake
                    .write_message(&[], &mut reply[1..])
                    .map_err(|_| handshake_reject("Handshake error", "handshake failed"))?;
                let State::Handshake(handshake) =
                    std::mem::replace(&mut self.state, State::ClientHello)
                else {
                    unreachable!()
                };
                let transport = handshake
                    .into_transport_mode()
                    .map_err(|_| handshake_reject("Handshake error", "handshake failed"))?;
                self.state = State::Ready(Box::new(transport));
                Ok(Step::Reply(encode_frame(&reply[..=written])))
            }
            State::Ready(transport) => {
                let mut plain = vec![0u8; frame.len()];
                let length = transport
                    .read_message(frame, &mut plain)
                    .map_err(|_| Rejected {
                        reply: Vec::new(),
                        reason: "cannot decrypt a message",
                    })?;
                let malformed = Rejected {
                    reply: Vec::new(),
                    reason: "malformed encrypted message",
                };
                if length < DATA_HEADER_LEN {
                    return Err(malformed);
                }
                let kind = u16::from_be_bytes([plain[0], plain[1]]);
                let data_len = usize::from(u16::from_be_bytes([plain[2], plain[3]]));
                if data_len != length - DATA_HEADER_LEN {
                    return Err(malformed);
                }
                plain.truncate(length);
                plain.drain(..DATA_HEADER_LEN);
                Ok(Step::Message(u32::from(kind), plain))
            }
        }
    }

    pub fn seal(&mut self, kind: u32, payload: &[u8]) -> io::Result<Vec<u8>> {
        let State::Ready(transport) = &mut self.state else {
            return Err(invalid("message before the handshake finished"));
        };
        let kind = u16::try_from(kind).map_err(|_| invalid("message type too large"))?;
        if payload.len() > usize::from(u16::MAX) - DATA_HEADER_LEN - TAG_LEN {
            return Err(invalid("message too large"));
        }
        let length = payload.len() as u16;
        let mut plain = Vec::with_capacity(DATA_HEADER_LEN + payload.len());
        plain.extend_from_slice(&kind.to_be_bytes());
        plain.extend_from_slice(&length.to_be_bytes());
        plain.extend_from_slice(payload);
        let mut sealed = vec![0u8; plain.len() + TAG_LEN];
        let written = transport
            .write_message(&plain, &mut sealed)
            .map_err(|_| invalid("cannot encrypt a message"))?;
        Ok(encode_frame(&sealed[..written]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::CString, os::unix::ffi::OsStrExt, sync::mpsc, thread, time::Duration};

    const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    fn mac() -> Mac {
        Mac::parse("02:00:00:ab:cd:ef").unwrap()
    }

    #[test]
    fn key_file_format() {
        let key = NoiseKey::parse(&format!("02:00:00:AB:CD:EF {KEY}\n"), &mac()).unwrap();
        assert_eq!(key.0[31], 31);
        assert_eq!(format!("{key:?}"), "NoiseKey(..)");
        for (text, reason) in [
            ("", "empty"),
            (KEY, "expected one line: MAC address and base64 key"),
            (
                &format!("02:00:00:ab:cd:ee {KEY}"),
                "the key belongs to a different device",
            ),
            (
                "02:00:00:ab:cd:ef AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHg==",
                "the key must be 32 bytes",
            ),
            (
                "02:00:00:ab:cd:ef not*base64",
                "the key is not valid base64",
            ),
            (
                "02:00:00:ab:cd:ef AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                "the all-zero key is not allowed",
            ),
            (
                &format!("02:00:00:ab:cd:ef {KEY}\n02:00:00:ab:cd:ef {KEY}"),
                "expected one line: MAC address and base64 key",
            ),
        ] {
            assert_eq!(NoiseKey::parse(text, &mac()).unwrap_err(), reason, "{text}");
        }
    }

    #[test]
    fn key_file_checks() {
        let dir = std::env::temp_dir().join(format!("opendot-key-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("api.key");
        fs::write(&path, format!("02:00:00:ab:cd:ef {KEY}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let error = NoiseKey::load(&path, &mac()).unwrap_err();
        assert!(error.contains("chmod 600"), "{error}");
        assert!(!error.contains(KEY));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(NoiseKey::load(&path, &mac()).is_ok());
        let link = dir.join("link.key");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(
            NoiseKey::load(&link, &mac())
                .unwrap_err()
                .contains("symbolic link")
        );
        assert!(NoiseKey::load(&dir.join("missing.key"), &mac()).is_err());
        let error = NoiseKey::load(&path, &Mac::parse("02:00:00:00:00:01").unwrap()).unwrap_err();
        assert!(
            error.contains("different device") && !error.contains(KEY),
            "{error}"
        );
        assert!(
            NoiseKey::load(&dir, &mac())
                .unwrap_err()
                .contains("not a regular file")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    fn within(limit: Duration, work: impl FnOnce() -> String + Send + 'static) -> String {
        let (done, result) = mpsc::channel();
        thread::spawn(move || {
            let _ = done.send(work());
        });
        result
            .recv_timeout(limit)
            .expect("blocked on a FIFO instead of refusing it")
    }

    #[test]
    fn fifo_is_refused_without_blocking() {
        let dir = std::env::temp_dir().join(format!("opendot-fifo-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("api.key");
        let _ = fs::remove_file(&fifo);
        let name = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

        let path = fifo.clone();
        let error = within(Duration::from_secs(2), move || {
            NoiseKey::load(&path, &mac()).unwrap_err()
        });
        assert!(error.contains("not a regular file"), "{error}");

        let path = fifo.clone();
        let error = within(Duration::from_secs(2), move || {
            let checked = fs::symlink_metadata(&path).unwrap();
            let opened = open_without_blocking(&path).unwrap().metadata().unwrap();
            assert!(!same_regular_file(&opened, &checked));
            "opened and refused".to_string()
        });
        assert_eq!(error, "opened and refused");
        fs::remove_dir_all(&dir).unwrap();
    }
}
