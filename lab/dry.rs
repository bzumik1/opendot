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
    sync::atomic::AtomicUsize,
};

#[derive(Default)]
struct Ear {
    speech: Mutex<Option<Instant>>,
    bytes: AtomicUsize,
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
        if speech
            && self.0.bytes.fetch_add(pcm.len(), Ordering::SeqCst) + pcm.len() >= 28_800
        {
            self.0.speech_end.lock().unwrap().get_or_insert_with(Instant::now);
        }
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        !cancel.load(Ordering::SeqCst)
    }
}

fn once(limits: fn() -> Limits, after: u64, first: u64, drip: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(48_000, 1, None));
        thread::sleep(Duration::from_secs(first));
        let _ = stream.write_all(&1000i16.to_le_bytes().repeat(14_400));
        for _ in 0..20 {
            thread::sleep(Duration::from_secs(4));
            if drip {
                let _ = stream.write_all(&1000i16.to_le_bytes().repeat(480));
            }
        }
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
        assert!(asked.elapsed() < Duration::from_secs(9), "no speech");
        thread::sleep(Duration::from_millis(1));
    }
    let spoken = ear.speech.lock().unwrap().unwrap();
    while ear.speech_end.lock().unwrap().is_none() {
        assert!(asked.elapsed() < Duration::from_secs(9), "the speech did not end");
        thread::sleep(Duration::from_millis(1));
    }
    let ended = ear.speech_end.lock().unwrap().unwrap();
    thread::sleep(Duration::from_millis(after));
    let due = Instant::now();
    let finished = message(3, "a", "", 0, 0, false);
    timers.receive(timers::decode(&finished).unwrap().unwrap());
    while ear.melody.lock().unwrap().is_none() {
        assert!(due.elapsed() < Duration::from_secs(45), "no melody");
        thread::sleep(Duration::from_millis(1));
    }
    let melody = ear.melody.lock().unwrap().unwrap();
    eprintln!(
        "DRY first {first} s, drip {drip}, response {:?} stall {:?} | due {} ms after the first sound, {} ms after the 300 ms ended | melody {} ms after due | report {:?}",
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
    thread::scope(|scope| {
        for first in [0, 6] {
            for drip in [false, true] {
                for after in [200, 2000] {
                    for _ in 0..3 {
                        scope.spawn(move || once(LIMITS, after, first, drip));
                    }
                }
            }
        }
    });
}
