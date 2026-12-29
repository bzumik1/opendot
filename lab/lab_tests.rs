use super::{tests::ticket, *};
use crate::{
    chime,
    http_source::{Limits, tests::origin},
    timers::{self, Parts, RING_LIMIT, Sound, Timers, tests::message},
};
use std::{io::Read, net::TcpListener, sync::OnceLock};

#[derive(Default)]
struct Gate {
    heard: Mutex<Vec<Instant>>,
    hold: AtomicBool,
    held: Mutex<Option<Instant>>,
}

struct Mouth(Arc<Gate>);

impl Sink for Mouth {
    fn begin(&mut self, _: Format) {
        if self.0.hold.load(Ordering::SeqCst) {
            *self.0.held.lock().unwrap() = Some(Instant::now());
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

fn wait<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(90), "{what}");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore]
fn lab_a_message_before_the_first_block() {
    for live in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let mut held = Vec::new();
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0; 1024]);
                held.push(stream);
            }
        });
        let gate = Arc::new(Gate::default());
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let player = Arc::new(Player::new(
            vec![origin(addr)],
            Limits {
                response: Duration::from_secs(30),
                ..Limits::default()
            },
            Box::new(Mouth(Arc::clone(&gate))),
            output,
            Box::new(|| false),
        ));
        let commanded = Arc::new(AtomicBool::new(false));
        let busy = Arc::clone(&commanded);
        let command = Arc::clone(&commanded);
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&player) as _),
            busy: Box::new(move || busy.load(Ordering::SeqCst)),
            command: Box::new(move || command.load(Ordering::SeqCst)),
            store: None,
            limit: RING_LIMIT,
        })
        .unwrap();
        timers.gate(true);
        let say = || {
            let ticket = ticket();
            let url = format!("http://{addr}/announce/x.wav?token=t");
            player
                .speak(&[&url], Order::now(), ticket.completion())
                .unwrap();
        };
        let finished = message(3, "a", "", 0, 0, false);
        timers.receive(timers::decode(&finished).unwrap().unwrap());
        let first = wait("no first melody", || {
            gate.heard.lock().unwrap().first().copied()
        });
        commanded.store(live, Ordering::SeqCst);
        gate.hold.store(true, Ordering::SeqCst);
        say();
        let accepted = wait("no acceptance", || *gate.held.lock().unwrap());
        say();
        gate.hold.store(false, Ordering::SeqCst);
        let next = wait("no next melody", || {
            gate.heard.lock().unwrap().get(1).copied()
        });
        println!(
            "DET command {live}: accepted {:.2} s after the first melody began, next melody heard {:.2} s after that acceptance, {:.2} s after the previous one",
            (accepted - first).as_secs_f64(),
            (next - accepted).as_secs_f64(),
            (next - first).as_secs_f64()
        );
        timers.close();
        player.close();
    }
}
