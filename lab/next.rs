use super::{tests::ticket, *};
use crate::{
    chime,
    http_source::{Limits, tests::origin},
    timers::{self, Parts, RING_LIMIT, Sound, Timers, tests::message},
    wav::tests::header,
};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    sync::OnceLock,
};

#[derive(Default)]
struct Gate {
    heard: Mutex<Vec<Instant>>,
    hold: AtomicBool,
    held: Mutex<Vec<Instant>>,
}

struct Mouth(Arc<Gate>);

impl Sink for Mouth {
    fn begin(&mut self, _: Format) {
        if self.0.hold.load(Ordering::SeqCst) {
            self.0.held.lock().unwrap().push(Instant::now());
            while self.0.hold.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        static MELODIES: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
        let melodies = MELODIES.get_or_init(|| {
            (0..8)
                .map(|pass| chime::pcm(Sound::Finished(pass)))
                .collect()
        });
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        if pcm.iter().any(|&byte| byte != 0)
            && melodies.iter().any(|melody| melody.starts_with(pcm))
        {
            self.0.heard.lock().unwrap().push(Instant::now());
        }
        let until = Instant::now() + Duration::from_micros(pcm.len() as u64 * 1_000_000 / 96_000);
        while Instant::now() < until && !cancel.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        !cancel.load(Ordering::SeqCst)
    }
}

fn server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let mut silent = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; 1024];
            let length = stream.read(&mut request).unwrap_or(0);
            if String::from_utf8_lossy(&request[..length]).contains("token=answer") {
                thread::spawn(move || {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                    let _ = stream.write_all(&header(48_000, 1, None));
                    let _ = stream.write_all(&1000i16.to_le_bytes().repeat(48_000));
                });
            } else {
                silent.push(stream);
            }
        }
    });
    addr
}

struct Bench {
    gate: Arc<Gate>,
    player: Arc<Player>,
    timers: Arc<Timers>,
    command: Arc<AtomicBool>,
    addr: SocketAddr,
    limits: Limits,
}

impl Bench {
    fn new(limits: Limits) -> Self {
        let addr = server();
        let gate = Arc::new(Gate::default());
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let player = Arc::new(Player::new(
            vec![origin(addr)],
            limits,
            Box::new(Mouth(Arc::clone(&gate))),
            output,
            Box::new(|| false),
        ));
        let command = Arc::new(AtomicBool::new(false));
        let busy = Arc::clone(&command);
        let commanded = Arc::clone(&command);
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&player) as _),
            busy: Box::new(move || busy.load(Ordering::SeqCst)),
            command: Box::new(move || commanded.load(Ordering::SeqCst)),
            store: None,
            limit: RING_LIMIT,
        })
        .unwrap();
        timers.gate(true);
        Self {
            gate,
            player,
            timers,
            command,
            addr,
            limits,
        }
    }

    fn say(&self, token: &str) {
        let url = format!("http://{}/announce/x.wav?token={token}", self.addr);
        self.player
            .speak(&[&url], Order::now(), ticket().completion())
            .unwrap();
    }

    fn ring(&self) -> Instant {
        let rang = Instant::now();
        let finished = message(3, "a", "", 0, 0, false);
        self.timers
            .receive(timers::decode(&finished).unwrap().unwrap());
        rang
    }

    fn close(self) {
        self.timers.close();
        self.player.close();
    }
}

fn wait<T>(limit: Duration, mut ready: impl FnMut() -> Option<T>) -> Option<T> {
    let started = Instant::now();
    loop {
        if let Some(value) = ready() {
            return Some(value);
        }
        if started.elapsed() >= limit {
            return None;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn seconds(from: Instant, at: Option<Instant>) -> String {
    at.map_or("never (60 s)".into(), |at| {
        format!("{:.2} s", at.saturating_duration_since(from).as_secs_f64())
    })
}

fn waiting_message_case(limits: Limits, second: &str) {
    let bench = Bench::new(limits);
    bench.say("silent");
    thread::sleep(Duration::from_millis(100));
    bench.gate.hold.store(true, Ordering::SeqCst);
    let rang = bench.ring();
    let early = wait(Duration::from_millis(2100), || {
        bench.gate.held.lock().unwrap().first().copied()
    });
    if early.is_some() {
        thread::sleep(Duration::from_millis(20));
    }
    let sent = Instant::now();
    bench.say(second);
    bench.gate.hold.store(false, Ordering::SeqCst);
    let heard = wait(Duration::from_secs(60), || {
        bench.gate.heard.lock().unwrap().first().copied()
    });
    println!(
        "NEXT waiting-M1 M2-{second} response {:?}: accepted {} after the ring, M2 sent {} after it, first melody heard {} after the ring",
        bench.limits.response,
        early.map_or("not before M2".into(), |at| seconds(rang, Some(at))),
        seconds(rang, Some(sent)),
        seconds(rang, heard)
    );
    bench.close();
}

fn cut_melody_case(limits: Limits, live: bool) {
    let bench = Bench::new(limits);
    bench.ring();
    let first = wait(Duration::from_secs(5), || {
        bench.gate.heard.lock().unwrap().first().copied()
    })
    .expect("no first melody");
    bench.command.store(live, Ordering::SeqCst);
    bench.gate.hold.store(true, Ordering::SeqCst);
    bench.say("silent");
    let accepted = wait(Duration::from_secs(60), || {
        bench.gate.held.lock().unwrap().first().copied()
    })
    .expect("no acceptance");
    bench.say("silent");
    bench.gate.hold.store(false, Ordering::SeqCst);
    let next = wait(Duration::from_secs(60), || {
        bench.gate.heard.lock().unwrap().get(1).copied()
    });
    println!(
        "NEXT cut-melody command {live} response {:?}: accepted {} after the previous melody began, next heard {} after that acceptance and {} after the previous one",
        bench.limits.response,
        seconds(first, Some(accepted)),
        seconds(accepted, next),
        seconds(first, next)
    );
    bench.close();
}

#[test]
#[ignore]
fn lab_next_melody() {
    let limits = LIMITS;
    for second in ["answer", "silent"] {
        waiting_message_case(limits, second);
    }
    for live in LIVE {
        cut_melody_case(limits, live);
    }
}
