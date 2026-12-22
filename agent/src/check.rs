use crate::{
    api::{self, Identity, Mac},
    noise::{self, BadFrame, Initiator, NoiseKey, Session, Step},
    proto::{Fields, Message, Value},
};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::Path,
    time::{Duration, Instant},
};

pub const KEY_FILE: &str = "/etc/opendot/api.key";
pub const DEADLINE: Duration = Duration::from_millis(1500);
const PORT: u16 = 6053;
const MAX_MESSAGE: usize = 256;
const CLIENT_INFO: &str = "opendot-agent check";

pub fn run() -> Result<(), String> {
    let name = crate::name_file::load(Path::new(crate::name_file::DEVICE_NAME_FILE));
    let identity = Identity::new(name, Mac::from_interface(api::DEFAULT_INTERFACE)?)?;
    let key = NoiseKey::load(Path::new(KEY_FILE), &identity.mac)?;
    probe(PORT, &key, &identity, DEADLINE)
        .map_err(|e| format!("the encrypted API check failed: {e}"))
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}

fn probe(port: u16, key: &NoiseKey, identity: &Identity, limit: Duration) -> io::Result<()> {
    let mut link = Link::connect(port, Instant::now() + limit)?;
    let (initiator, opening) = Initiator::new(key)?;
    link.write(&opening)?;
    let hello = link.frame(noise::MAX_HANDSHAKE_FRAME)?;
    if hello != noise::server_hello(&identity.name, &identity.mac) {
        return Err(invalid("the server hello has another name or MAC address"));
    }
    let reply = link.frame(noise::MAX_HANDSHAKE_FRAME)?;
    let mut client = Client {
        session: initiator.finish(&reply)?,
        link,
    };
    let hello = Message::default()
        .string(1, CLIENT_INFO)
        .uint(2, api::API_VERSION_MAJOR)
        .uint(3, api::API_VERSION_MINOR)
        .into_bytes();
    let response = client.exchange(api::HELLO_REQUEST, &hello, api::HELLO_RESPONSE)?;
    check_hello(&response, &identity.name)?;
    client.exchange_empty(api::PING_REQUEST, api::PING_RESPONSE)?;
    client.exchange_empty(api::DISCONNECT_REQUEST, api::DISCONNECT_RESPONSE)?;
    client.link.expect_close()
}

fn check_hello(payload: &[u8], expected: &str) -> io::Result<()> {
    let (mut major, mut name) = (None, None);
    for field in Fields::new(payload) {
        match field.map_err(|_| invalid("malformed hello response"))? {
            (1, Value::Varint(value)) => major = Some(value),
            (4, Value::Bytes(value)) => name = Some(value),
            _ => {}
        }
    }
    if major != Some(api::API_VERSION_MAJOR) {
        return Err(invalid("the hello response has another API version"));
    }
    if name != Some(expected.as_bytes()) {
        return Err(invalid("the hello response has another name"));
    }
    Ok(())
}

struct Client<'a> {
    session: Session<'a>,
    link: Link,
}

impl Client<'_> {
    fn exchange(&mut self, kind: u32, payload: &[u8], expected: u32) -> io::Result<Vec<u8>> {
        let request = self.session.seal(kind, payload)?;
        self.link.write(&request)?;
        let frame = self.link.frame(self.session.limit(MAX_MESSAGE))?;
        match self.session.step(&frame) {
            Ok(Step::Message(kind, payload)) if kind == expected => Ok(payload),
            Ok(_) => Err(invalid("unexpected message type")),
            Err(rejected) => Err(invalid(rejected.reason)),
        }
    }

    fn exchange_empty(&mut self, kind: u32, expected: u32) -> io::Result<()> {
        if self.exchange(kind, &[], expected)?.is_empty() {
            return Ok(());
        }
        Err(invalid("unexpected data in an empty message"))
    }
}

struct Link {
    stream: TcpStream,
    deadline: Instant,
    buffer: Vec<u8>,
}

impl Link {
    fn connect(port: u16, deadline: Instant) -> io::Result<Self> {
        let address = (Ipv4Addr::LOCALHOST, port).into();
        let stream = TcpStream::connect_timeout(&address, remaining(deadline)?)?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            deadline,
            buffer: Vec::new(),
        })
    }

    fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            self.stream
                .set_write_timeout(Some(remaining(self.deadline)?))?;
            match self.stream.write(bytes) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(written) => bytes = &bytes[written..],
                Err(e) if is_retry(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn fill(&mut self) -> io::Result<usize> {
        let mut chunk = [0u8; 512];
        loop {
            self.stream
                .set_read_timeout(Some(remaining(self.deadline)?))?;
            match self.stream.read(&mut chunk) {
                Ok(read) => {
                    self.buffer.extend_from_slice(&chunk[..read]);
                    return Ok(read);
                }
                Err(e) if is_retry(&e) => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn frame(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        loop {
            match noise::split_frame(&mut self.buffer, limit) {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                Err(BadFrame::Indicator) => {
                    return Err(invalid("the server did not use encryption"));
                }
                Err(BadFrame::TooLarge) => return Err(invalid("frame too large")),
            }
            if self.fill()? == 0 {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "the server closed the connection early",
                ));
            }
        }
    }

    fn expect_close(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() && self.fill()? == 0 {
            remaining(self.deadline)?;
            return Ok(());
        }
        Err(invalid("unexpected data after the disconnect"))
    }
}

fn is_retry(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
    )
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| io::Error::new(ErrorKind::TimedOut, "no complete answer in time"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::{
            Config,
            tests::{KEY, identity, noise_config, start, start_counted, wait_for_free_slots},
        },
        proto::PREAMBLE as PLAINTEXT,
        voice::Voice,
    };
    use std::{net::TcpListener, sync::Arc, thread};

    const OTHER_KEY: &str = "HxwdHhscGxoZGBcWFRQTEhEQDw4NDAsKCQgHBgUEAwI=";
    const SHORT: Duration = Duration::from_millis(300);

    fn key(text: &str) -> NoiseKey {
        NoiseKey::parse(&format!("02:00:00:ab:cd:ef {text}"), &identity().mac).unwrap()
    }

    fn named(name: &str) -> Identity {
        Identity::new(Some(name.into()), identity().mac).unwrap()
    }

    fn failure(port: u16, key: &NoiseKey, identity: &Identity, limit: Duration) -> String {
        let started = Instant::now();
        let error = probe(port, key, identity, limit).unwrap_err().to_string();
        let elapsed = started.elapsed();
        assert!(elapsed < limit + Duration::from_secs(1), "{elapsed:?}");
        assert!(!error.contains(KEY) && !error.contains(OTHER_KEY));
        error
    }

    fn fake(serve: impl FnOnce(TcpStream) + Send + 'static) -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || serve(listener.accept().unwrap().0));
        port
    }

    fn answer(bytes: Vec<u8>) -> u16 {
        fake(move |mut stream| {
            let _ = stream.write_all(&bytes);
            let _ = io::copy(&mut stream, &mut io::sink());
        })
    }

    fn refused(bytes: Vec<u8>) -> String {
        failure(answer(bytes), &key(KEY), &identity(), DEADLINE)
    }

    fn real_reply(kind: u32) -> (u32, Vec<u8>) {
        let payload = match kind {
            api::HELLO_REQUEST => hello_response(api::API_VERSION_MAJOR, "opendot-abcdef"),
            _ => Vec::new(),
        };
        (kind + 1, payload)
    }

    fn hello_response(major: u64, name: &str) -> Vec<u8> {
        Message::default()
            .uint(1, major)
            .string(4, name)
            .into_bytes()
    }

    fn encrypted(
        reply: impl Fn(u32) -> (u32, Vec<u8>) + Send + 'static,
        finish: impl FnOnce(&mut TcpStream) + Send + 'static,
    ) -> u16 {
        fake(move |mut stream| {
            let key = key(KEY);
            let identity = identity();
            let mut session = Session::new(&key, &identity.name, &identity.mac);
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 512];
            loop {
                while let Ok(Some(frame)) = session.take_frame(&mut buffer, MAX_MESSAGE) {
                    let (bytes, last) = match session.step(&frame) {
                        Ok(Step::Reply(bytes)) => (bytes, false),
                        Ok(Step::Message(kind, _)) => {
                            let (answer, payload) = reply(kind);
                            let last = kind == api::DISCONNECT_REQUEST;
                            (session.seal(answer, &payload).unwrap(), last)
                        }
                        Err(_) => return,
                    };
                    if stream.write_all(&bytes).is_err() {
                        return;
                    }
                    if last {
                        return finish(&mut stream);
                    }
                }
                match stream.read(&mut chunk) {
                    Ok(read) if read > 0 => buffer.extend_from_slice(&chunk[..read]),
                    _ => return,
                }
            }
        })
    }

    fn bad_reply(wrong: u32, answer: u32, payload: Vec<u8>) -> String {
        let port = encrypted(
            move |kind| match kind == wrong {
                true => (answer, payload.clone()),
                false => real_reply(kind),
            },
            |_| {},
        );
        failure(port, &key(KEY), &identity(), DEADLINE)
    }

    #[test]
    fn the_target_is_the_default_loopback_listener() {
        assert_eq!(
            format!("{}:{PORT}", Ipv4Addr::LOCALHOST),
            api::DEFAULT_LISTEN
        );
        assert_eq!(DEADLINE, Duration::from_millis(1500));
    }

    #[test]
    fn passes_against_the_real_server_and_frees_its_slot() {
        let (addr, slots) = start_counted(noise_config());
        for _ in 0..6 {
            probe(addr.port(), &key(KEY), &identity(), DEADLINE).unwrap();
            wait_for_free_slots(&slots);
        }
    }

    #[test]
    fn passes_against_the_real_server_with_voice() {
        let mut config = noise_config();
        config.voice = Some(Arc::new(Voice::synthetic()));
        let port = start(config).port();
        probe(port, &key(KEY), &identity(), DEADLINE).unwrap();
    }

    #[test]
    fn the_real_server_with_another_identity_or_key_fails() {
        let port = start(noise_config()).port();
        let other = Identity::new(
            Some("opendot-abcdef".into()),
            Mac::parse("02:00:00:ab:cd:ee").unwrap(),
        )
        .unwrap();
        for identity in [named("other"), other] {
            let error = failure(port, &key(KEY), &identity, DEADLINE);
            assert_eq!(error, "the server hello has another name or MAC address");
        }
        let error = failure(port, &key(OTHER_KEY), &identity(), DEADLINE);
        assert_eq!(error, "the server uses a different key");
        probe(port, &key(KEY), &identity(), DEADLINE).unwrap();
    }

    #[test]
    fn the_real_plaintext_server_fails() {
        let port = start(Config::new(identity(), Arc::new(|| None))).port();
        let result = probe(port, &key(KEY), &identity(), DEADLINE);
        assert!(result.is_err());
    }

    #[test]
    fn a_missing_server_fails() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let error = probe(port, &key(KEY), &identity(), DEADLINE).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
    }

    #[test]
    fn malformed_handshakes_fail() {
        let hello = noise::encode_frame(&noise::server_hello("opendot-abcdef", &identity().mac));
        let after_hello = |frame: &[u8]| [hello.clone(), noise::encode_frame(frame)].concat();
        for (bytes, expected) in [
            (vec![PLAINTEXT, 0, 2], "the server did not use encryption"),
            (vec![noise::PREAMBLE, 0, 129], "frame too large"),
            (
                noise::encode_frame(b"\x01opendot-abcdef\x00"),
                "the server hello has another name or MAC address",
            ),
            (
                after_hello(&[0; 49]),
                "the server did not prove that it has the key",
            ),
            (after_hello(&[0; 5]), "malformed handshake reply"),
            (after_hello(&[]), "the server refused the handshake"),
            (
                after_hello(b"\x01any other text"),
                "the server refused the handshake",
            ),
        ] {
            assert_eq!(refused(bytes), expected);
        }
    }

    #[test]
    fn wrong_encrypted_answers_fail() {
        let name = || hello_response(api::API_VERSION_MAJOR, "other");
        let version = hello_response(2, "opendot-abcdef");
        let type_error = "unexpected message type";
        let empty_error = "unexpected data in an empty message";
        let (hello, ping, bye) = (
            api::HELLO_REQUEST,
            api::PING_REQUEST,
            api::DISCONNECT_REQUEST,
        );
        for (wrong, answer, payload, expected) in [
            (
                hello,
                api::HELLO_RESPONSE,
                name(),
                "the hello response has another name",
            ),
            (
                hello,
                api::HELLO_RESPONSE,
                version,
                "the hello response has another API version",
            ),
            (
                hello,
                api::HELLO_RESPONSE,
                vec![0x0a, 5],
                "malformed hello response",
            ),
            (
                hello,
                api::HELLO_RESPONSE,
                vec![0; MAX_MESSAGE + 1],
                "frame too large",
            ),
            (hello, api::PING_RESPONSE, Vec::new(), type_error),
            (ping, api::PING_REQUEST, Vec::new(), type_error),
            (ping, api::PING_RESPONSE, vec![1], empty_error),
            (bye, api::PING_RESPONSE, Vec::new(), type_error),
            (bye, api::DISCONNECT_RESPONSE, vec![1], empty_error),
        ] {
            assert_eq!(bad_reply(wrong, answer, payload), expected);
        }
    }

    #[test]
    fn the_connection_must_close_after_the_disconnect() {
        let port = encrypted(real_reply, |_| {});
        probe(port, &key(KEY), &identity(), DEADLINE).unwrap();

        let port = encrypted(real_reply, |stream| {
            let _ = stream.write_all(&[noise::PREAMBLE]);
        });
        let error = failure(port, &key(KEY), &identity(), DEADLINE);
        assert_eq!(error, "unexpected data after the disconnect");

        let port = encrypted(real_reply, |stream| {
            let _ = io::copy(stream, &mut io::sink());
        });
        let error = failure(port, &key(KEY), &identity(), SHORT);
        assert_eq!(error, "no complete answer in time");
    }

    #[test]
    fn silence_and_slow_data_do_not_extend_the_deadline() {
        let silent = answer(Vec::new());
        let slow = fake(|mut stream| {
            let _ = stream.write_all(&[noise::PREAMBLE, 0, 100]);
            while stream.write_all(&[1]).is_ok() {
                thread::sleep(Duration::from_millis(20));
            }
        });
        for port in [silent, slow] {
            let started = Instant::now();
            let error = failure(port, &key(KEY), &identity(), SHORT);
            assert_eq!(error, "no complete answer in time");
            assert!(started.elapsed() >= SHORT);
        }
    }

    #[test]
    fn every_check_starts_a_fresh_handshake() {
        let key = key(KEY);
        let (_, first) = Initiator::new(&key).unwrap();
        let (_, second) = Initiator::new(&key).unwrap();
        assert_eq!(first[..7], second[..7]);
        assert_ne!(first[7..], second[7..]);
    }
}
