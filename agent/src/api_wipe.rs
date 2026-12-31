use super::{tests::*, *};
use crate::{
    test_memory::{Left, MARK, left_by, mark},
    voice::{
        AUDIO, AudioSource, Capture, EVENT_RESPONSE, FRAME_BYTES, Mute, RUN_REQUEST, RUN_RESPONSE,
        SUBSCRIBE_REQUEST, Supply, Timing,
    },
};
use std::sync::mpsc;

const RUN_END: u64 = 2;
const FRAMES: u32 = 3;

struct Marked {
    left: u32,
    lost_after_read: bool,
}

impl AudioSource for Marked {
    fn read(&mut self, frame: &mut [u8; FRAME_BYTES]) -> Supply {
        let Some(left) = self.left.checked_sub(1) else {
            return Supply::End;
        };
        self.left = left;
        mark(frame);
        Supply::Frame
    }

    fn capture(&self) -> Capture {
        if self.lost_after_read && self.left < FRAMES {
            Capture::Lost
        } else {
            Capture::Running
        }
    }

    #[cfg(any(
        feature = "simulated-peripherals",
        all(feature = "panel-ring", opendot_ul9)
    ))]
    fn discard(&mut self) {}
}

enum Peer {
    Noise(Box<NoiseClient>),
    Plain(TcpStream, Vec<u8>),
}

impl Peer {
    fn connect(addr: SocketAddr, noise: bool) -> Self {
        if noise {
            let client = NoiseClient::connect(addr);
            client.limit_receive_buffer();
            return Self::Noise(Box::new(client));
        }
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Self::Plain(stream, Vec::new())
    }

    fn handshake(&mut self) {
        if let Self::Noise(client) = self {
            client.handshake(KEY).unwrap();
        }
    }

    fn send(&mut self, kind: u32, payload: &[u8]) {
        match self {
            Self::Noise(client) => client.send(kind as u16, payload),
            Self::Plain(stream, _) => stream.write_all(&encode_frame(kind, payload)).unwrap(),
        }
    }

    fn receive(&mut self) -> (u32, Vec<u8>) {
        let Self::Plain(stream, heard) = self else {
            let Self::Noise(client) = self else {
                unreachable!()
            };
            return client.receive().expect("connection closed");
        };
        loop {
            if let Some((frame, used)) = parse_frame(heard).unwrap() {
                heard.drain(..used);
                if frame.kind != PING_REQUEST {
                    return (frame.kind, frame.payload);
                }
                stream.write_all(&encode_frame(PING_RESPONSE, &[])).unwrap();
                continue;
            }
            let mut chunk = [0; 4096];
            let read = stream.read(&mut chunk).unwrap();
            assert_ne!(read, 0, "connection closed");
            heard.extend_from_slice(&chunk[..read]);
        }
    }

    fn expect(&mut self, kind: u32) -> Vec<u8> {
        let (received, payload) = self.receive();
        assert_eq!(received, kind);
        payload
    }

    fn expect_marks(&mut self) {
        assert_eq!(self.expect(AUDIO), audio());
    }

    fn end_run(&mut self) {
        let end = Message::default().uint(1, RUN_END).into_bytes();
        self.send(EVENT_RESPONSE, &end);
    }
}

fn audio() -> Vec<u8> {
    Message::default()
        .bytes(1, &MARK.repeat(FRAME_BYTES / MARK.len()))
        .into_bytes()
}

fn config(noise: bool, voice: Option<Voice>) -> Config {
    let mut config = if noise {
        noise_config()
    } else {
        Config::new(identity(), Arc::new(|| None))
    };
    config.voice = voice.map(Arc::new);
    config
}

fn serves_without_a_trace(
    label: &str,
    noise: bool,
    source: fn(u32) -> Marked,
    client: fn(&Voice, Peer),
) {
    let voice = Voice::with_source(
        Timing::default(),
        Box::new(move |frames| Some(Box::new(source(frames)))),
    );
    let config = config(noise, Some(voice));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let left = thread::scope(|scope| {
        let voice = config.voice.as_deref().unwrap();
        scope.spawn(move || {
            let mut peer = Peer::connect(addr, noise);
            peer.handshake();
            peer.send(HELLO_REQUEST, &[]);
            peer.expect(HELLO_RESPONSE);
            let request = Message::default().bool(1, true).uint(2, 4).into_bytes();
            peer.send(SUBSCRIBE_REQUEST, &request);
            peer.send(PING_REQUEST, &[]);
            peer.expect(PING_RESPONSE);
            voice.set_mute(Mute::Off);
            voice.start(FRAMES).unwrap();
            assert!(!peer.expect(RUN_REQUEST).is_empty());
            peer.send(RUN_RESPONSE, &[]);
            client(voice, peer);
        });
        let (stream, _) = listener.accept().unwrap();
        left_by(|| Connection::new(stream, &config, Instant::now()).run())
    });
    let _ = left.assert_no_marks(&format!("{label}, noise {noise}"));
}

fn whole(left: u32) -> Marked {
    Marked {
        left,
        lost_after_read: false,
    }
}

fn endless(_frames: u32) -> Marked {
    whole(u32::MAX)
}

fn lost(left: u32) -> Marked {
    Marked {
        left,
        lost_after_read: true,
    }
}

#[test]
fn a_connection_leaves_no_audio_in_freed_memory() {
    for noise in [false, true] {
        serves_without_a_trace("a run to its end", noise, whole, |_, mut peer| {
            for _ in 0..FRAMES {
                peer.expect_marks();
            }
            assert_eq!(peer.expect(AUDIO), [0x10, 1]);
            peer.end_run();
            peer.send(DISCONNECT_REQUEST, &[]);
            peer.expect(DISCONNECT_RESPONSE);
        });
        serves_without_a_trace("a stopped run", noise, endless, |voice, mut peer| {
            peer.expect_marks();
            voice.stop();
            loop {
                match peer.receive() {
                    (AUDIO, payload) => assert_eq!(payload, audio()),
                    (kind, payload) => break assert_eq!((kind, payload), (RUN_REQUEST, vec![])),
                }
            }
        });
        serves_without_a_trace(
            "an input lost after the read",
            noise,
            lost,
            |_, mut peer| {
                assert!(peer.expect(RUN_REQUEST).is_empty());
            },
        );
        serves_without_a_trace("a client that goes away", noise, endless, |_, mut peer| {
            peer.expect_marks();
        });
    }
}

fn with_connection<'a, T: Send>(
    config: &'a Config,
    work: impl FnOnce(Connection<'a>, mpsc::Sender<()>) -> T + Send,
    client: impl FnOnce(Peer, mpsc::Receiver<()>) + Send,
) -> Left<T> {
    let noise = config.encryption.is_some();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (go, wait) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            let mut peer = Peer::connect(addr, noise);
            peer.handshake();
            client(peer, wait);
        });
        let (stream, _) = listener.accept().unwrap();
        left_by(|| {
            limit_send_buffer(&stream).unwrap();
            let mut connection = Connection::new(stream, config, Instant::now());
            let mut chunk = [0u8; 1024];
            while connection.noise.as_ref().is_some_and(|n| !n.ready()) {
                let read = connection.stream.read(&mut chunk).unwrap();
                connection.buffer.extend_from_slice(&chunk[..read]);
                assert!(connection.next_frame().unwrap().is_none());
            }
            if let Some(voice) = config.voice.as_deref() {
                connection.voice = Some(voice.attach().unwrap());
            }
            work(connection, go)
        })
    })
}

fn fill(connection: &mut Connection, audio: &[u8]) {
    while connection.outbox.waiting.len() < 3 {
        connection.send(AUDIO, audio).unwrap();
    }
    assert!(!connection.outbox.started.is_empty());
}

#[test]
fn queued_audio_is_wiped_with_the_connection() {
    let audio = &audio()[..];
    for noise in [false, true] {
        let config = config(noise, Some(Voice::synthetic()));
        let dropped = with_connection(
            &config,
            |mut connection, _go| {
                fill(&mut connection, audio);
                drop(connection);
            },
            |_peer, wait| assert!(wait.recv().is_err()),
        );
        dropped.assert_no_marks(&format!("dropped with a queue, noise {noise}"));

        let failed = with_connection(
            &config,
            |mut connection, go| {
                fill(&mut connection, audio);
                go.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while connection.send(AUDIO, audio).is_ok() {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(connection.outbox.waiting.len() >= 3);
            },
            |peer, wait| {
                wait.recv().unwrap();
                drop(peer);
            },
        );
        failed.assert_no_marks(&format!("a failed send, noise {noise}"));
    }
}

#[test]
fn a_sent_message_is_wiped_at_once() {
    let audio = &audio()[..];
    for (noise, voice) in [(false, true), (true, true), (false, false), (true, false)] {
        let config = config(noise, voice.then(Voice::synthetic));
        let sent = with_connection(
            &config,
            |mut connection, _go| {
                connection.send(AUDIO, audio).unwrap();
                let outbox = &connection.outbox;
                assert_eq!((outbox.waiting.len(), outbox.started.capacity()), (0, 0));
                connection
            },
            |mut peer, _wait| peer.expect_marks(),
        );
        drop(sent.assert_no_marks(&format!("sent, noise {noise}, voice {voice}")));
    }
}

#[test]
fn a_refused_message_is_wiped() {
    let audio = &audio()[..];
    let config = config(true, Some(Voice::synthetic()));
    let refused = with_connection(
        &config,
        |mut connection, _go| {
            let too_large = usize::from(u16::MAX);
            let mut long = Wiped::new(vec![0; too_large]);
            long = Wiped::new([audio, &long].concat());
            assert!(connection.send(AUDIO, &long).is_err());
            assert!(connection.send(u32::MAX, audio).is_err());
        },
        |_peer, wait| assert!(wait.recv().is_err()),
    );
    refused.assert_no_marks("refused by the encryption");
}
