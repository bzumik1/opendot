use super::{tests::ticket, *};
use crate::{
    chime,
    http_source::{
        Limits,
        tests::{origin, serve},
    },
    proto::Message,
    speech::Ticket,
    timers::{self, ALARM_WAIT, Parts, RING_LIMIT, Sound, Timers, tests::message},
    wav::tests::header,
};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{Condvar, OnceLock},
};

pub(crate) const PASS_LIMIT: Duration = Duration::from_millis(2500);
const BYTES_PER_SECOND: u64 = 96_000;

#[derive(Default)]
pub(crate) struct Ear {
    starts: Mutex<Vec<Instant>>,
    speech: Mutex<Option<Instant>>,
    changed: Condvar,
}

impl Ear {
    pub(crate) fn melodies(&self) -> usize {
        self.starts.lock().unwrap().len()
    }

    pub(crate) fn melody(&self, index: usize) -> Instant {
        let (starts, timeout) = self
            .changed
            .wait_timeout_while(
                self.starts.lock().unwrap(),
                Duration::from_secs(12),
                |starts| starts.len() <= index,
            )
            .unwrap();
        assert!(!timeout.timed_out(), "no melody {index}");
        starts[index]
    }
}

pub(crate) struct Earpiece(pub(crate) Arc<Ear>);

impl Sink for Earpiece {
    fn begin(&mut self, _: Format) {}

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        static MELODIES: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
        let melodies = MELODIES.get_or_init(|| {
            (0..8)
                .map(|pass| chime::pcm(Sound::Finished(pass)))
                .collect()
        });
        if pcm.iter().any(|&byte| byte != 0)
            && melodies.iter().any(|melody| melody.starts_with(pcm))
        {
            self.0.starts.lock().unwrap().push(Instant::now());
            self.0.changed.notify_all();
        }
        if pcm.starts_with(&1000i16.to_le_bytes().repeat(2)) {
            *self.0.speech.lock().unwrap() = Some(Instant::now());
        }
        let until =
            Instant::now() + Duration::from_micros(pcm.len() as u64 * 1_000_000 / BYTES_PER_SECOND);
        while Instant::now() < until && !cancel.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        !cancel.load(Ordering::SeqCst)
    }
}

pub(crate) fn ring(timers: &Timers) {
    let finished = message(3, "a", "", 0, 0, false);
    timers.receive(timers::decode(&finished).unwrap().unwrap());
}

pub(crate) fn due_pass(timers: &Timers, after: Option<Instant>) -> Instant {
    let started = Instant::now();
    loop {
        if let Some(due) = timers.pass_due()
            && after.is_none_or(|after| due > after)
        {
            return due;
        }
        assert!(started.elapsed() < Duration::from_secs(8), "no pass is due");
        thread::sleep(Duration::from_millis(1));
    }
}

pub(crate) struct Alarm {
    pub(crate) player: Arc<Player>,
    pub(crate) timers: Arc<Timers>,
    pub(crate) ear: Arc<Ear>,
    pub(crate) engaged: Arc<AtomicBool>,
    output: Arc<Output>,
}

impl Alarm {
    pub(crate) fn new(origins: Vec<Origin>, limits: Limits) -> Self {
        let ear = Arc::new(Ear::default());
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let player = Arc::new(Player::new(
            origins,
            limits,
            Box::new(Earpiece(Arc::clone(&ear))),
            Arc::clone(&output),
            Box::new(|| false),
        ));
        let engaged = Arc::new(AtomicBool::new(false));
        let busy = Arc::clone(&engaged);
        let timers = Timers::start(Parts {
            chimer: Some(Arc::clone(&player) as Arc<dyn Chimer>),
            busy: Box::new(move || busy.load(Ordering::SeqCst)),
            store: None,
            limit: RING_LIMIT,
        })
        .unwrap();
        timers.gate(true);
        Self {
            player,
            timers,
            ear,
            engaged,
            output,
        }
    }

    pub(crate) fn pass_after_due(&self, due: Instant, what: &str) {
        let heard = self.ear.melody(self.ear.melodies());
        let waited = heard.saturating_duration_since(due);
        eprintln!("ALARM {what}: {} ms after due", waited.as_millis());
        assert!(waited <= PASS_LIMIT, "{what}: {waited:?}");
        assert!(
            waited + Duration::from_millis(100) >= ALARM_WAIT,
            "{what}: {waited:?}"
        );
    }

    fn command_stop(&self) {
        let stop = Message::default()
            .fixed32(1, 1)
            .bool(2, true)
            .uint(3, 2)
            .into_bytes();
        let mut link = self.output.attach().unwrap();
        link.receive(1, &stop, Some(&*self.player)).unwrap();
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        self.timers.close();
        self.player.close();
    }
}

struct Hanging {
    addr: SocketAddr,
    done: Arc<AtomicBool>,
}

impl Drop for Hanging {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
    }
}

fn hanging(head: bool) -> Hanging {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let over = Arc::clone(&done);
    thread::spawn(move || {
        let mut held = Vec::new();
        while !over.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(2));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            let _ = stream.read(&mut [0; 1024]);
            if head {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            }
            held.push(stream);
        }
    });
    Hanging { addr, done }
}

fn patient() -> Limits {
    Limits {
        response: Duration::from_secs(30),
        ..Limits::speech()
    }
}

fn silent_alarm(source: &Hanging) -> Alarm {
    Alarm::new(vec![origin(source.addr)], patient())
}

fn say(alarm: &Alarm, addr: SocketAddr) -> Arc<Ticket> {
    let ticket = ticket();
    let _ = alarm.player.speak(
        &[&format!("http://{addr}/announce/x.wav?token=t")],
        Order::now(),
        ticket.completion(),
    );
    ticket
}

#[test]
fn an_alarm_replaces_speech_without_sound_in_time() {
    for head in [false, true] {
        let source = hanging(head);
        let alarm = silent_alarm(&source);
        alarm.engaged.store(true, Ordering::SeqCst);
        let speech = say(&alarm, source.addr);
        thread::sleep(Duration::from_millis(100));
        ring(&alarm.timers);
        let due = due_pass(&alarm.timers, None);
        alarm.pass_after_due(due, if head { "header only" } else { "no answer" });
        assert_eq!(speech.played(), Some(false));
    }
}

#[test]
fn a_ringing_alarm_comes_back_in_time_over_speech_without_sound() {
    for head in [false, true] {
        let source = hanging(head);
        let alarm = silent_alarm(&source);
        ring(&alarm.timers);
        let first = alarm.ear.melody(0);
        alarm.engaged.store(true, Ordering::SeqCst);
        let speech = say(&alarm, source.addr);
        let due = due_pass(&alarm.timers, Some(first));
        alarm.pass_after_due(
            due,
            if head {
                "ringing, header only"
            } else {
                "ringing, no answer"
            },
        );
        assert_eq!(speech.played(), Some(false));
    }
}

fn row(every: u64, ringing: bool) {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    let over = AtomicBool::new(false);
    thread::scope(|scope| {
        let mut passed = None;
        if ringing {
            ring(&alarm.timers);
            passed = Some(alarm.ear.melody(0));
        }
        alarm.engaged.store(true, Ordering::SeqCst);
        scope.spawn(|| {
            while !over.load(Ordering::SeqCst) {
                say(&alarm, source.addr);
                thread::sleep(Duration::from_millis(every));
            }
        });
        thread::sleep(Duration::from_millis(100));
        if !ringing {
            ring(&alarm.timers);
        }
        for pass in 0..2 {
            let due = due_pass(&alarm.timers, passed);
            let what = format!("a message every {every} ms, ringing {ringing}, pass {pass}");
            alarm.pass_after_due(due, &what);
            passed = Some(due);
        }
        over.store(true, Ordering::SeqCst);
    });
}

#[test]
fn messages_every_half_second_do_not_add_up_before_the_alarm() {
    row(500, false);
}

#[test]
fn messages_every_second_and_a_half_do_not_add_up_before_the_alarm() {
    row(1500, false);
}

#[test]
fn messages_every_half_second_do_not_add_up_while_the_alarm_rings() {
    row(500, true);
}

#[test]
fn messages_every_second_and_a_half_do_not_add_up_while_the_alarm_rings() {
    row(1500, true);
}

fn sound(frames: usize) -> crate::http_source::tests::Script {
    serve(move |mut stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(48_000, 1, None));
        let _ = stream.write_all(&1000i16.to_le_bytes().repeat(frames));
    })
}

#[test]
fn speech_that_sounds_is_left_alone_and_the_silence_after_it_is_not() {
    let audible = sound(48_000 * 4);
    let source = hanging(true);
    let alarm = Alarm::new(vec![origin(audible.addr), origin(source.addr)], patient());
    alarm.engaged.store(true, Ordering::SeqCst);
    let speech = ticket();
    let began = Instant::now();
    alarm
        .player
        .speak(
            &[
                &format!("http://{}/announce/x.wav?token=t", audible.addr),
                &format!("http://{}/announce/x.wav?token=t", source.addr),
            ],
            Order::now(),
            speech.completion(),
        )
        .unwrap();
    thread::sleep(Duration::from_millis(100));
    ring(&alarm.timers);
    let heard = alarm.ear.melody(0);
    let spoken = alarm.ear.speech.lock().unwrap().expect("no speech");
    assert!(
        heard - began >= Duration::from_secs(4),
        "{:?}",
        heard - began
    );
    assert!(
        heard.saturating_duration_since(spoken) <= Duration::from_millis(500),
        "{:?}",
        heard - spoken
    );
    assert_eq!(speech.played(), Some(false));
}

#[test]
fn a_media_stop_ends_silent_speech_and_not_the_due_alarm() {
    let source = hanging(true);
    let alarm = silent_alarm(&source);
    alarm.engaged.store(true, Ordering::SeqCst);
    let speech = say(&alarm, source.addr);
    ring(&alarm.timers);
    let due = due_pass(&alarm.timers, None);
    alarm.engaged.store(false, Ordering::SeqCst);
    let stopped = Instant::now();
    alarm.command_stop();
    let heard = alarm.ear.melody(0);
    assert!(heard - stopped < Duration::from_secs(1));
    assert!(heard - due <= PASS_LIMIT);
    assert_eq!(speech.played(), Some(false));
    assert!(alarm.timers.pass_due().is_some());
}
