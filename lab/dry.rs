use super::*;
use crate::{
    chime,
    http_source::{Limits, tests::origin},
    timers::{self, Parts, RING_LIMIT, Sound, Timers, tests::message},
    wav::tests::header,
};
use std::{
    io::{Read, Write},
    net::TcpListener,
};

#[derive(Default)]
struct Ear {
    speech: Mutex<Option<Instant>>,
    speech_end: Mutex<Option<Instant>>,
    melody: Mutex<Option<Instant>>,
}

struct Speaks(Arc<Ear>);

impl Sink for Speaks {
    fn begin(&mut self, _: Format) {}

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        let speech = pcm.starts_with(&1000i16.to_le_bytes().repeat(2));
        if speech {
            self.0.speech.lock().unwrap().get_or_insert_with(Instant::now);
        } else if pcm.iter().any(|&byte| byte != 0)
            && chime::pcm(Sound::Finished(0)).starts_with(pcm)
        {
            self.0.melody.lock().unwrap().get_or_insert_with(Instant::now);
        }
        thread::sleep(Duration::from_micros(pcm.len() as u64 * 1_000_000 / 96_000));
        if speech {
            *self.0.speech_end.lock().unwrap() = Some(Instant::now());
        }
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        !cancel.load(Ordering::SeqCst)
    }
}

fn once(limits: fn() -> Limits, after: u64) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(48_000, 1, None));
        let _ = stream.write_all(&1000i16.to_le_bytes().repeat(14_400));
        thread::sleep(Duration::from_secs(90));
    });
    let ear = Arc::new(Ear::default());
    let output = Arc::new(Output::default());
    output.set_percent(100, "test");
    let player = Arc::new(Player::new(
        vec![origin(addr)],
        limits(),
        Box::new(Speaks(Arc::clone(&ear))),
        output,
        Box::new(|| false),
    ));
    let timers = Timers::start(Parts {
        chimer: Some(Arc::clone(&player) as Arc<dyn timers::Chimer>),
        busy: Box::new(|| false),
        command: Box::new(|| false),
        store: None,
        limit: RING_LIMIT,
    })
    .unwrap();
    timers.gate(true);
    let done = crate::announce::tests::ticket();
    Speaker::speak(
        &*player,
        &[&format!("http://{addr}/announce/x.wav?token=t")],
        Order::now(),
        done.completion(),
    )
    .unwrap();
    let asked = Instant::now();
    while ear.speech.lock().unwrap().is_none() {
        assert!(asked.elapsed() < Duration::from_secs(5), "no speech");
        thread::sleep(Duration::from_millis(1));
    }
    let spoken = ear.speech.lock().unwrap().unwrap();
    thread::sleep(Duration::from_millis(after));
    let due = Instant::now();
    let finished = message(3, "a", "", 0, 0, false);
    timers.receive(timers::decode(&finished).unwrap().unwrap());
    while ear.melody.lock().unwrap().is_none() {
        assert!(due.elapsed() < Duration::from_secs(45), "no melody");
        thread::sleep(Duration::from_millis(1));
    }
    let melody = ear.melody.lock().unwrap().unwrap();
    let ended = ear.speech_end.lock().unwrap().unwrap();
    eprintln!(
        "DRY response {:?} stall {:?} | due {} ms after the first sound, {} ms after its last | melody {} ms after due | report {:?}",
        limits().response,
        limits().stall,
        (due - spoken).as_millis(),
        (due - ended).as_millis(),
        (melody - due).as_millis(),
        done.played(),
    );
    timers.close();
    player.close();
}

#[test]
fn lab_dry() {
    for after in [500, 2000, 4000] {
        for _ in 0..3 {
            once(LIMITS, after);
        }
    }
}
