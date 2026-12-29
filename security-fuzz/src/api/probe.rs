use super::*;
use crate::source::Source;
use std::{cell::RefCell, net::Ipv4Addr};

thread_local! {
    static LISTENER: RefCell<(u16, Option<TcpListener>)> = const { RefCell::new((0, None)) };
}

struct Mute;

impl output::Playback for Mute {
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

fn listen(host: u16) -> TcpListener {
    let [high, low] = host.to_be_bytes();
    TcpListener::bind((Ipv4Addr::new(127, 1, high, low), 0)).expect("a loopback listener")
}

fn pair() -> (TcpStream, TcpStream) {
    LISTENER.with_borrow_mut(|(host, listener)| {
        loop {
            let open = listener.get_or_insert_with(|| listen(*host));
            let address = open.local_addr().expect("a bound address");
            match TcpStream::connect(address) {
                Ok(client) => {
                    let (server, _) = open.accept().expect("the same connection");
                    return (client, server);
                }
                Err(e) if e.kind() == ErrorKind::AddrNotAvailable && *host < u16::MAX => {
                    *host += 1;
                    *listener = None;
                }
                Err(e) => panic!("no loopback connection: {e}"),
            }
        }
    })
}

fn config(choices: u8) -> Config {
    let identity = Identity::new(
        Some("fuzz-dot".into()),
        Mac::parse("02:00:00:00:00:01").expect("the test MAC parses"),
    )
    .expect("the test name is valid");
    let mut config = Config::new(identity, Arc::new(|| Some(5)));
    config.write_timeout = Duration::from_secs(2);
    if choices & 1 != 0 {
        config
            .enable_voice(Arc::new(Voice::synthetic()))
            .expect("a new voice");
    }
    if choices & 2 != 0 {
        config.output = Some(Arc::new(Output::default()));
    }
    if choices & 4 != 0 {
        config.player = Some(Arc::new(Mute));
    }
    if choices & 8 != 0 {
        config.diagnostics = Some(Arc::new(Diagnostics::default()));
    }
    config
}

fn serve(config: &Config, sent: &[u8]) -> Vec<u8> {
    let (client, server) = pair();
    let mut reader = client.try_clone().expect("a second handle");
    let reading = thread::spawn(move || {
        let mut heard = Vec::new();
        let _ = reader.read_to_end(&mut heard);
        heard
    });
    (&client).write_all(sent).expect("the peer reads");
    client
        .shutdown(std::net::Shutdown::Write)
        .expect("a connected socket");
    let _ = Connection::new(server, config, Instant::now()).run();
    reading.join().expect("the reader ends")
}

fn converse(config: &Config, sent: &[u8]) {
    let heard = serve(config, sent);
    let greeted = matches!(parse_frame(sent), Ok(Some((frame, _))) if frame.kind == HELLO_REQUEST);
    if !greeted {
        assert!(heard.is_empty());
        return;
    }
    let mut rest = &heard[..];
    let mut first = true;
    while let Ok(Some((frame, used))) = parse_frame(rest) {
        if first {
            assert_eq!(frame.kind, HELLO_RESPONSE);
        }
        first = false;
        rest = &rest[used..];
    }
    assert!(matches!(parse_frame(rest), Ok(None)));
}

pub fn raw(data: &[u8]) {
    let mut source = Source::new(data);
    let choices = source.byte();
    if choices & 0x30 == 0x30 {
        let mut config = config(choices);
        let key = NoiseKey::parse(
            "02:00:00:00:00:01 BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=\n",
            &config.identity.mac,
        );
        config.encryption = Some(Arc::new(key.expect("the test key parses")));
        serve(&config, source.rest());
    } else {
        converse(&config(choices), source.rest());
    }
}

pub fn deaf(data: &[u8]) {
    let mut source = Source::new(data);
    let mut config = config(source.byte());
    config.write_timeout = Duration::from_millis(20);
    let (client, server) = pair();
    for socket in [&client, &server] {
        for option in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
            let size: libc::c_int = 4096;
            let set = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    option,
                    (&raw const size).cast(),
                    size_of::<libc::c_int>() as libc::socklen_t,
                )
            };
            assert_eq!(set, 0);
        }
    }
    let hello = encode_frame(HELLO_REQUEST, &[]);
    (&client)
        .write_all(&[&hello, source.rest()].concat())
        .expect("a connected socket");
    client
        .shutdown(std::net::Shutdown::Write)
        .expect("a connected socket");
    let started = Instant::now();
    let _ = Connection::new(server, &config, started).run();
    assert!(started.elapsed() < Duration::from_secs(5));
}

const NAPS: usize = 500;

pub fn slow(data: &[u8]) {
    let mut source = Source::new(data);
    let mut config = config(source.byte() | 1);
    config.write_timeout = Duration::from_secs(20);
    let pause = Duration::from_millis(u64::from(source.byte() % 4));
    let step = 1 << (9 + source.byte() % 8);
    let times = usize::from(source.byte());
    let mut asked = Vec::new();
    let mut plain = true;
    while !source.is_empty() {
        let kind = match source_kind(source.byte()) {
            5 | 6 => PING_RESPONSE,
            kind => kind,
        };
        let payload = if source.bool() { source.block() } else { &[] };
        plain &= payload.is_empty();
        asked.extend(encode_frame(kind, payload));
    }
    let times = times.min(16 * 1024 / asked.len().max(1));
    let mut sent = encode_frame(HELLO_REQUEST, &[]);
    sent.extend(asked.repeat(times));
    sent.extend(encode_frame(PING_REQUEST, &[]));
    let pings = asked_pings(&sent);
    let (client, server) = pair();
    let reading = thread::spawn(move || {
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("a connected socket");
        if let Err(e) = (&client).write_all(&sent) {
            assert!(!plain, "closed on good requests: {e}");
            return;
        }
        let mut heard = Vec::new();
        let mut chunk = vec![0; step];
        let mut answered = 0;
        let mut naps = 0;
        while answered < pings {
            if naps < NAPS {
                thread::sleep(pause);
                naps += 1;
            }
            let read = match (&client).read(&mut chunk) {
                Ok(0) if !plain => return,
                Ok(0) => panic!("closed after {answered} of {pings} answers"),
                Ok(read) => read,
                Err(e) if e.kind() == ErrorKind::ConnectionReset && !plain => return,
                Err(e) => panic!("no answer in time: {e}"),
            };
            heard.extend_from_slice(&chunk[..read]);
            while let Ok(Some((frame, used))) = parse_frame(&heard) {
                heard.drain(..used);
                answered += usize::from(frame.kind == PING_RESPONSE);
            }
        }
    });
    let _ = Connection::new(server, &config, Instant::now()).run();
    reading.join().expect("every request is answered");
}

fn asked_pings(mut sent: &[u8]) -> usize {
    let mut pings = 0;
    while let Ok(Some((frame, used))) = parse_frame(sent) {
        pings += usize::from(frame.kind == PING_REQUEST);
        sent = &sent[used..];
    }
    pings
}

pub fn messages(data: &[u8]) {
    let mut source = Source::new(data);
    let config = config(source.byte());
    let mut sent = encode_frame(HELLO_REQUEST, &[]);
    while !source.is_empty() {
        let kind = match source.byte() {
            choice @ 0..=191 => source_kind(choice),
            _ => source.u32() & 0xffff,
        };
        let payload = if source.bool() { source.block() } else { &[] };
        sent.extend(encode_frame(kind, payload));
    }
    converse(&config, &sent);
}

fn source_kind(choice: u8) -> u32 {
    const KINDS: [u32; 20] = [
        1, 5, 6, 7, 8, 9, 11, 11, 11, 20, 20, 36, 37, 62, 65, 89, 92, 119, 121, 115,
    ];
    KINDS[usize::from(choice) % KINDS.len()]
}

pub fn identity(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let strict = |text: &str| {
        let parts: Vec<_> = text.split(':').collect();
        parts.len() == 6
            && parts
                .iter()
                .all(|part| part.len() == 2 && part.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    if let Some(mac) = Mac::parse(&text) {
        assert!(strict(text.trim()));
        assert_eq!(mac.to_string(), text.trim().to_uppercase());
        assert!(valid_name(&format!("opendot-{}", mac.compact())));
    }
    if valid_name(&text) {
        assert!((1..=31).contains(&text.len()));
        assert!(text.is_ascii() && !text.starts_with('-') && !text.ends_with('-'));
    }
}
