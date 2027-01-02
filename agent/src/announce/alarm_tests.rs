use super::{tests::ticket, *};
use crate::{
    chime,
    http_source::{
        Limits,
        tests::{origin, serve},
    },
    proto::Message,
    speech::Ticket,
    timers::{
        self, ALARM_WAIT, Heard, Listener, Parts, Pass, RING_LIMIT, Sound, Timers, tests::message,
    },
    wav::tests::header,
};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{Condvar, OnceLock, atomic::AtomicUsize},
};

pub(crate) const PASS_LIMIT: Duration = Duration::from_millis(2500);
const BYTES_PER_SECOND: u64 = 96_000;

#[derive(Default)]
pub(crate) struct Ear {
    starts: Mutex<Vec<Instant>>,
    stalled: AtomicBool,
    speech: Mutex<Option<Instant>>,
    changed: Condvar,
    closed: AtomicBool,
    broken: AtomicBool,
    knocks: AtomicUsize,
    told: AtomicUsize,
    spoke: AtomicUsize,
    needed: AtomicUsize,
    draining: AtomicBool,
}

impl Ear {
    pub(crate) fn melodies(&self) -> usize {
        self.starts.lock().unwrap().len()
    }

    pub(crate) fn melody(&self, index: usize) -> Instant {
        let found = self.find(index);
        found.unwrap_or_else(|| panic!("no melody {index}"))
    }

    fn find(&self, index: usize) -> Option<Instant> {
        let (starts, _) = self
            .changed
            .wait_timeout_while(
                self.starts.lock().unwrap(),
                Duration::from_secs(12),
                |starts| starts.len() <= index,
            )
            .unwrap();
        starts.get(index).copied()
    }
}

const PLAYING_BYTES: usize = 8_160;

pub(crate) struct Earpiece {
    ear: Arc<Ear>,
    melody: Option<usize>,
    taken: usize,
}

impl Earpiece {
    pub(crate) fn new(ear: Arc<Ear>) -> Self {
        Self {
            ear,
            melody: None,
            taken: 0,
        }
    }
}

fn melodies() -> &'static [Vec<u8>] {
    static MELODIES: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    MELODIES.get_or_init(|| {
        (0..8)
            .map(|pass| chime::pcm(Sound::Finished(pass)))
            .collect()
    })
}

impl Sink for Earpiece {
    fn begin(&mut self, _: Format) {
        self.melody = None;
        self.taken = 0;
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        if self.melody.is_none()
            && pcm.iter().any(|&byte| byte != 0)
            && melodies().iter().any(|melody| melody.starts_with(pcm))
        {
            self.ear.knocks.fetch_add(1, Ordering::SeqCst);
            while self.ear.closed.load(Ordering::SeqCst) {
                if cancel.load(Ordering::SeqCst) {
                    return false;
                }
                thread::sleep(Duration::from_millis(1));
            }
            if self.ear.broken.load(Ordering::SeqCst) {
                return false;
            }
            self.melody = Some(0);
        }
        self.taken += pcm.len();
        if let Some(taken) = self.melody {
            self.melody = Some(taken + pcm.len());
        }
        if pcm.starts_with(&1000i16.to_le_bytes().repeat(2)) {
            *self.ear.speech.lock().unwrap() = Some(Instant::now());
        }
        while self.ear.stalled.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        let until =
            Instant::now() + Duration::from_micros(pcm.len() as u64 * 1_000_000 / BYTES_PER_SECOND);
        let buffered = self.taken <= PLAYING_BYTES;
        while !buffered && Instant::now() < until && !cancel.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        while self.ear.draining.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        !cancel.load(Ordering::SeqCst)
    }

    fn started(&mut self) -> bool {
        let needed = PLAYING_BYTES.max(self.ear.needed.load(Ordering::SeqCst));
        let playing = self.taken >= needed;
        if playing && self.melody.is_none() {
            let _ =
                self.ear
                    .spoke
                    .compare_exchange(0, self.taken, Ordering::SeqCst, Ordering::SeqCst);
        }
        if playing && let Some(taken) = self.melody {
            self.ear.told.store(taken, Ordering::SeqCst);
            self.ear.starts.lock().unwrap().push(Instant::now());
            self.ear.changed.notify_all();
        }
        playing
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

#[derive(Default)]
struct Record {
    accepted: Mutex<Vec<(Instant, Instant)>>,
    messages: Mutex<Vec<Instant>>,
    passes: Mutex<Vec<u32>>,
    changed: Condvar,
    begun: Mutex<Vec<Instant>>,
    late: AtomicBool,
}

#[derive(Default)]
struct Door {
    hold: AtomicUsize,
    inside: AtomicBool,
    released: AtomicBool,
}

impl Door {
    fn pass(&self) {
        if self.hold.load(Ordering::SeqCst) > 0 && self.hold.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.inside.store(true, Ordering::SeqCst);
            let started = Instant::now();
            while !self.released.load(Ordering::SeqCst)
                && started.elapsed() < Duration::from_secs(20)
            {
                pause(1);
            }
        }
    }

    fn entered(&self) {
        let started = Instant::now();
        while !self.inside.load(Ordering::SeqCst) {
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "nobody at the door"
            );
            pause(1);
        }
    }

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl Record {
    fn message(&self) {
        self.messages.lock().unwrap().push(Instant::now());
    }

    fn accepted(&self, index: usize) -> (Instant, Instant) {
        let found = self
            .changed
            .wait_timeout_while(
                self.accepted.lock().unwrap(),
                Duration::from_secs(12),
                |accepted| accepted.len() <= index,
            )
            .unwrap()
            .0
            .get(index)
            .copied();
        found.unwrap_or_else(|| panic!("no acceptance {index}"))
    }
}

struct Recording(Arc<Player>, Arc<Record>);

impl Chimer for Recording {
    fn hold(&self, revision: u64) -> Option<Instant> {
        self.0.hold(revision)
    }

    fn chime(&self, sound: Sound, insist: bool, busy: bool) -> Result<Started, Declined> {
        let asked = Instant::now();
        let done = self.0.chime(sound, insist, busy);
        if done.is_ok()
            && let Sound::Finished(pass) = sound
        {
            self.1.passes.lock().unwrap().push(pass);
            self.1
                .accepted
                .lock()
                .unwrap()
                .push((asked, Instant::now()));
            self.1.changed.notify_all();
        }
        done
    }

    fn silence(&self, id: u64) {
        self.0.silence(id);
    }

    fn arm(&self, revision: u64, pass: Option<Pass>) {
        while self.1.late.load(Ordering::SeqCst)
            && pass.is_some_and(|pass| pass.due <= Instant::now())
        {
            pause(1);
        }
        self.0.arm(revision, pass);
    }

    fn listen(&self, listener: Listener) {
        let record = Arc::clone(&self.1);
        self.0.listen(Box::new(move |id, heard| {
            if heard == Heard::Begun {
                record.begun.lock().unwrap().push(Instant::now());
            }
            listener(id, heard);
        }));
    }
}

pub(crate) struct Alarm {
    pub(crate) player: Arc<Player>,
    pub(crate) timers: Arc<Timers>,
    pub(crate) ear: Arc<Ear>,
    pub(crate) engaged: Arc<AtomicBool>,
    commanded: Arc<AtomicBool>,
    microphone: Arc<AtomicBool>,
    output: Arc<Output>,
    record: Arc<Record>,
    door: Arc<Door>,
}

impl Alarm {
    pub(crate) fn new(origins: Vec<Origin>, limits: Limits) -> Self {
        Self::with(origins, limits, |ear, _| Box::new(Earpiece::new(ear)))
    }

    fn with(
        origins: Vec<Origin>,
        limits: Limits,
        sink: impl FnOnce(Arc<Ear>, Arc<Output>) -> Box<dyn Sink + Send>,
    ) -> Self {
        let ear = Arc::new(Ear::default());
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let microphone = Arc::new(AtomicBool::new(false));
        let open = Arc::clone(&microphone);
        let door = Arc::<Door>::default();
        let way = Arc::clone(&door);
        let player = Arc::new(Player::new(
            origins,
            limits,
            sink(Arc::clone(&ear), Arc::clone(&output)),
            Arc::clone(&output),
            Box::new(move || {
                way.pass();
                open.load(Ordering::SeqCst)
            }),
        ));
        let engaged = Arc::new(AtomicBool::new(false));
        let busy = Arc::clone(&engaged);
        let commanded = Arc::new(AtomicBool::new(false));
        let command = Arc::clone(&commanded);
        let record = Arc::<Record>::default();
        let recording = Recording(Arc::clone(&player), Arc::clone(&record));
        let timers = Timers::start(Parts {
            chimer: Some(Arc::new(recording)),
            busy: Box::new(move || busy.load(Ordering::SeqCst)),
            command: Box::new(move |player, revision| {
                let active = command.load(Ordering::SeqCst);
                (active, active.then(|| player.hold(revision)).flatten())
            }),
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
            commanded,
            microphone,
            output,
            record,
            door,
        }
    }

    pub(crate) fn pass_after_due(&self, before: usize, due: Instant, what: &str) {
        self.pass_between(
            before,
            due,
            what,
            ALARM_WAIT - Duration::from_millis(100),
            PASS_LIMIT,
        );
    }

    fn pass_between(
        &self,
        before: usize,
        from: Instant,
        what: &str,
        least: Duration,
        most: Duration,
    ) {
        let block = self.ear.find(before).unwrap_or_else(|| {
            panic!("{what}: no melody {before}; {}", self.story(from));
        });
        let waited = block
            .checked_duration_since(from)
            .unwrap_or_else(|| panic!("{what}: a melody before its time; {}", self.story(from)));
        eprintln!("ALARM {what}: {} ms after due", waited.as_millis());
        assert!(
            waited >= least && waited <= most,
            "{what}: {waited:?}; {}",
            self.story(from)
        );
    }

    fn story(&self, from: Instant) -> String {
        let after = |at: Instant| match at.checked_duration_since(from) {
            Some(later) => later.as_millis() as i128,
            None => -(from.duration_since(at).as_millis() as i128),
        };
        let accepted = self.record.accepted.lock().unwrap();
        let accepted: Vec<_> = accepted.iter().map(|&(_, at)| after(at)).collect();
        let blocks = self.ear.starts.lock().unwrap();
        let blocks: Vec<_> = blocks.iter().map(|&at| after(at)).collect();
        let messages = self.record.messages.lock().unwrap();
        let messages: Vec<_> = messages.iter().map(|&at| after(at)).collect();
        format!("in ms: accepted {accepted:?}, first blocks {blocks:?}, messages {messages:?}")
    }

    fn passes(&self) -> Vec<u32> {
        self.record.passes.lock().unwrap().clone()
    }

    fn door(&self, open: bool) {
        self.ear.closed.store(!open, Ordering::SeqCst);
    }

    fn at_door(&self, times: usize) {
        let started = Instant::now();
        while self.ear.knocks.load(Ordering::SeqCst) < times {
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "no melody {times} at the door"
            );
            pause(2);
        }
    }

    fn microphone(&self, open: bool) {
        self.microphone.store(open, Ordering::SeqCst);
        if open {
            self.player.interrupt();
        }
    }

    fn command(&self, live: bool) {
        self.engaged.store(live, Ordering::SeqCst);
        self.commanded.store(live, Ordering::SeqCst);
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
        self.record.late.store(false, Ordering::SeqCst);
        self.door.release();
        self.ear.stalled.store(false, Ordering::SeqCst);
        self.ear.draining.store(false, Ordering::SeqCst);
        self.timers.close();
        self.player.close();
    }
}

struct Hanging {
    addr: SocketAddr,
    done: Arc<AtomicBool>,
    asked: Arc<AtomicUsize>,
}

impl Hanging {
    fn asked(&self) {
        let started = Instant::now();
        while self.asked.load(Ordering::SeqCst) == 0 {
            assert!(started.elapsed() < Duration::from_secs(8), "not asked");
            pause(1);
        }
    }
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
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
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
            count.fetch_add(1, Ordering::SeqCst);
            if head {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            }
            held.push(stream);
        }
    });
    Hanging { addr, done, asked }
}

fn closing() -> Hanging {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let over = Arc::clone(&done);
    thread::spawn(move || {
        while !over.load(Ordering::SeqCst) {
            if listener.accept().is_err() {
                thread::sleep(Duration::from_millis(2));
            }
        }
    });
    Hanging {
        addr,
        done,
        asked: Arc::default(),
    }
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
    let spoken = alarm.player.speak(
        &[&format!("http://{addr}/announce/x.wav?token=t")],
        Order::now(),
        ticket.completion(),
    );
    if spoken.is_ok() {
        alarm.record.message();
    }
    ticket
}

fn an_alarm_replaces_speech_without_sound_in_time() {
    for head in [false, true] {
        let source = hanging(head);
        let alarm = silent_alarm(&source);
        alarm.engaged.store(true, Ordering::SeqCst);
        let speech = say(&alarm, source.addr);
        thread::sleep(Duration::from_millis(100));
        ring(&alarm.timers);
        let due = due_pass(&alarm.timers, None);
        alarm.pass_after_due(0, due, if head { "header only" } else { "no answer" });
        assert_eq!(speech.played(), Some(false));
    }
}

fn a_ringing_alarm_comes_back_in_time_over_speech_without_sound() {
    for head in [false, true] {
        let source = hanging(head);
        let alarm = silent_alarm(&source);
        ring(&alarm.timers);
        let first = alarm.ear.melody(0);
        due_pass(&alarm.timers, Some(first));
        alarm.command(true);
        let speech = say(&alarm, source.addr);
        let due = due_pass(&alarm.timers, Some(first));
        alarm.pass_between(
            1,
            due,
            if head {
                "ringing, header only"
            } else {
                "ringing, no answer"
            },
            Duration::ZERO,
            SOON,
        );
        assert_eq!(speech.played(), Some(false));
    }
}

struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn row(every: u64, ringing: bool) {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    let over = AtomicBool::new(false);
    thread::scope(|scope| {
        let _stop = Stop(&over);
        let mut passed = None;
        if ringing {
            ring(&alarm.timers);
            passed = Some(alarm.ear.melody(0));
            due_pass(&alarm.timers, passed);
        }
        alarm.command(true);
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
        for (before, pass) in (usize::from(ringing)..).zip(0..2) {
            let due = due_pass(&alarm.timers, passed);
            let what = format!("a message every {every} ms, ringing {ringing}, pass {pass}");
            alarm.pass_after_due(before, due, &what);
            passed = Some(due);
        }
    });
}

fn messages_every_half_second_do_not_add_up_before_the_alarm() {
    row(500, false);
}

fn messages_every_second_and_a_half_do_not_add_up_before_the_alarm() {
    row(1500, false);
}

fn messages_every_half_second_do_not_add_up_while_the_alarm_rings() {
    row(500, true);
}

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

fn speech_that_sounds_is_left_alone_and_the_silence_after_it_is_not() {
    let audible = sound(48_000 * 4);
    let source = hanging(true);
    let alarm = Alarm::new(vec![origin(audible.addr), origin(source.addr)], patient());
    alarm.command(true);
    let speech = ticket();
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
    let after = heard.saturating_duration_since(spoken);
    assert!(
        after >= Duration::from_millis(1700) && after <= PASS_LIMIT,
        "{after:?}"
    );
    assert_eq!(speech.played(), Some(false));
}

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
    while speech.played().is_none() && stopped.elapsed() < Duration::from_secs(5) {
        pause(5);
    }
    assert_eq!(
        speech.played(),
        Some(false),
        "the report of the stopped speech"
    );
    assert!(alarm.timers.pass_due().is_some());
}

const SOON: Duration = Duration::from_millis(400);

fn pause(millis: u64) {
    thread::sleep(Duration::from_millis(millis));
}

fn engine(delay: Duration, millis: usize) -> Hanging {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let over = Arc::clone(&done);
    thread::spawn(move || {
        while !over.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(2));
                continue;
            };
            thread::spawn(move || {
                stream.set_nonblocking(false).unwrap();
                let _ = stream.read(&mut [0; 1024]);
                thread::sleep(delay);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                let _ = stream.write_all(&header(48_000, 1, Some(96 * millis as u32)));
                let _ = stream.write_all(&1000i16.to_le_bytes().repeat(48 * millis));
            });
        }
    });
    Hanging {
        addr,
        done,
        asked: Arc::default(),
    }
}

fn url_of(addr: SocketAddr) -> String {
    format!("http://{addr}/announce/x.wav?token=t")
}

#[derive(Clone, Copy)]
enum Case {
    After(u64),
    Chimed,
}

fn trial(case: Case, delay: u64, shift: u64) -> (bool, Duration, Duration) {
    let speech = engine(Duration::from_millis(delay), 300);
    let chime = engine(Duration::ZERO, 2500);
    let alarm = Alarm::new(vec![origin(speech.addr), origin(chime.addr)], patient());
    alarm.command(true);
    let urls = [url_of(chime.addr), url_of(speech.addr)];
    let urls: Vec<&str> = urls.iter().map(String::as_str).collect();
    let done = ticket();
    let asked;
    match case {
        Case::After(run) => {
            ring(&alarm.timers);
            pause(run + shift);
            asked = Instant::now();
            alarm
                .player
                .speak(&urls[1..], Order::now(), done.completion())
                .unwrap();
        }
        Case::Chimed => {
            asked = Instant::now();
            alarm
                .player
                .speak(&urls, Order::now(), done.completion())
                .unwrap();
            pause(200);
            ring(&alarm.timers);
        }
    }
    let started = Instant::now();
    while done.played().is_none() {
        assert!(started.elapsed() < Duration::from_secs(20));
        pause(5);
    }
    if done.played() == Some(true) {
        return (true, Duration::ZERO, Duration::ZERO);
    }
    let heard = alarm.ear.melody(0);
    let held = match case {
        Case::After(_) => asked,
        Case::Chimed => alarm.ear.speech.lock().unwrap().expect("no chime"),
    };
    let (_, accepted) = alarm.record.accepted(0);
    (
        false,
        heard.saturating_duration_since(held),
        accepted.saturating_duration_since(held),
    )
}

fn table(name: &str, case: Case) {
    for delay in [50, 300, 500, 1000, 1500, 3000] {
        let trials: Vec<_> = (0..20)
            .map(|i| thread::spawn(move || trial(case, delay, i * 13)))
            .collect();
        let results: Vec<_> = trials
            .into_iter()
            .map(|trial| trial.join().unwrap())
            .collect();
        let heard = results.iter().filter(|result| result.0).count();
        let latest = results.iter().map(|result| result.1).max().unwrap();
        let accepted = results.iter().map(|result| result.2).max().unwrap();
        let slowest = results.iter().max_by_key(|result| result.1).unwrap().2;
        eprintln!(
            "TABLE {name} | {delay} ms | heard {heard}/20 | alarm at most {} ms after H, accepted at most {} ms after H",
            latest.as_millis(),
            accepted.as_millis()
        );
        if delay <= 1500 {
            assert_eq!(heard, 20, "{name} {delay}");
        } else {
            assert_eq!(heard, 0, "{name} {delay}");
            assert!(
                accepted <= PASS_LIMIT,
                "{name}: accepted {accepted:?} after H"
            );
            assert!(
                latest <= PASS_LIMIT,
                "{name}: first block {latest:?} after H, its acceptance {slowest:?} after H"
            );
        }
    }
}

fn an_answer_3_s_after_the_timer_is_heard_up_to_1_5_s_to_its_first_sound() {
    table("answer, timer ended 3 s before it", Case::After(3000));
}

fn an_answer_1_s_after_the_timer_is_heard_up_to_1_5_s_to_its_first_sound() {
    table("answer, timer ended 1 s before it", Case::After(1000));
}

fn an_announcement_after_its_chime_is_heard_up_to_1_5_s_to_its_first_sound() {
    table("announcement, 2.5 s chime", Case::Chimed);
}

fn an_answer_3_s_after_the_timer_with_300_ms_to_its_first_sound_is_heard() {
    assert!(trial(Case::After(3000), 300, 0).0);
}

fn rows_with_cues_and_with_messages_that_fail_do_not_add_up() {
    let source = hanging(false);
    let failing = closing();
    for (cued, addr, least) in [
        (true, source.addr, ALARM_WAIT - Duration::from_millis(100)),
        (false, failing.addr, Duration::ZERO),
    ] {
        for every in [500, 1500] {
            let alarm = Alarm::new(vec![origin(addr)], patient());
            alarm.command(cued);
            let over = AtomicBool::new(false);
            thread::scope(|scope| {
                let _stop = Stop(&over);
                scope.spawn(|| {
                    while !over.load(Ordering::SeqCst) {
                        if cued {
                            let url = url_of(addr);
                            if Playback::announce(&*alarm.player, &url, Order::now()).is_ok() {
                                alarm.record.message();
                            }
                        } else {
                            say(&alarm, addr);
                        }
                        pause(every);
                    }
                });
                pause(100);
                let rang = Instant::now();
                ring(&alarm.timers);
                let due = due_pass(&alarm.timers, None);
                let what = format!("row every {every} ms, cues {cued}");
                let from = if cued { due } else { rang };
                alarm.pass_between(0, from, &what, least, PASS_LIMIT);
            });
        }
    }
}

fn sounding_and_silent_messages_in_turn_hold_the_alarm_for_30_s_and_no_longer() {
    let audible = engine(Duration::ZERO, 2000);
    let source = hanging(false);
    let alarm = Alarm::new(vec![origin(audible.addr), origin(source.addr)], patient());
    let over = AtomicBool::new(false);
    thread::scope(|scope| {
        let _stop = Stop(&over);
        scope.spawn(|| {
            for addr in [audible.addr, source.addr].into_iter().cycle() {
                if over.load(Ordering::SeqCst) {
                    break;
                }
                say(&alarm, addr);
                pause(1000);
            }
        });
        pause(100);
        ring(&alarm.timers);
        let due = due_pass(&alarm.timers, None);
        while alarm.ear.melodies() == 0 && due.elapsed() < Duration::from_secs(29) {
            pause(100);
        }
        alarm.pass_between(
            0,
            due,
            "sounding and silent in turn",
            Duration::from_secs(30),
            Duration::from_millis(30_500),
        );
    });
}

fn only_an_open_microphone_holds_the_alarm_after_30_s() {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    alarm.command(true);
    alarm.microphone.store(true, Ordering::SeqCst);
    ring(&alarm.timers);
    pause(32_000);
    assert_eq!(alarm.ear.melodies(), 0);
    let closed = Instant::now();
    alarm.microphone.store(false, Ordering::SeqCst);
    alarm.pass_between(
        0,
        closed,
        "open microphone past 30 s",
        Duration::ZERO,
        Duration::from_secs(1),
    );
}

fn an_open_microphone_moves_the_start_of_the_2_s() {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    alarm.command(true);
    alarm.microphone.store(true, Ordering::SeqCst);
    ring(&alarm.timers);
    pause(3000);
    alarm.microphone.store(false, Ordering::SeqCst);
    let closed = Instant::now();
    say(&alarm, source.addr);
    alarm.pass_between(
        0,
        closed,
        "after the microphone",
        Duration::from_millis(1700),
        PASS_LIMIT,
    );
}

fn mute_and_unmute_start_the_pass_again_and_a_second_timer_does_not() {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    say(&alarm, source.addr);
    pause(100);
    ring(&alarm.timers);
    pause(1000);
    alarm.timers.gate(false);
    pause(500);
    assert_eq!(alarm.ear.melodies(), 0);
    alarm.timers.gate(true);
    let due = due_pass(&alarm.timers, None);
    alarm.pass_after_due(0, due, "after an unmute");

    let alarm = silent_alarm(&source);
    say(&alarm, source.addr);
    pause(100);
    ring(&alarm.timers);
    let due = due_pass(&alarm.timers, None);
    pause(1000);
    let second = message(3, "b", "", 0, 0, false);
    alarm
        .timers
        .receive(timers::decode(&second).unwrap().unwrap());
    alarm.pass_after_due(0, due, "a second timer");
}

fn speech_silent_for_4_9_s_at_the_due_time_loses_at_5_s() {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    alarm.command(true);
    let said = Instant::now();
    say(&alarm, source.addr);
    pause(4900);
    ring(&alarm.timers);
    alarm.pass_between(
        0,
        said,
        "silent for 5 s",
        Duration::from_millis(4950),
        Duration::from_millis(5400),
    );
}

fn a_cut_melody_comes_back_at_most_one_retry_after_its_time() {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    ring(&alarm.timers);
    let first = alarm.ear.melody(0);
    pause(500);
    alarm.command(true);
    say(&alarm, source.addr);
    let due = due_pass(&alarm.timers, Some(first));
    alarm.pass_between(
        1,
        due,
        "cut melody",
        Duration::ZERO,
        Duration::from_millis(350),
    );
    let back = alarm.ear.melody(1) - first;
    let length = Duration::from_millis(chime::pcm(Sound::Finished(0)).len() as u64 / 96);
    assert!(back <= length + Duration::from_millis(3850), "{back:?}");
}

fn an_alarm_older_than_30_s_rings_again_after_each_cut() {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    ring(&alarm.timers);
    alarm.ear.melody(0);
    pause(31_000);
    let mut heard = alarm.ear.melody(alarm.ear.melodies());
    for cut in 0..3 {
        pause(300);
        let before = alarm.ear.melodies();
        say(&alarm, source.addr);
        let due = due_pass(&alarm.timers, Some(heard));
        alarm.pass_between(
            before,
            due,
            &format!("cut {cut}"),
            Duration::ZERO,
            PASS_LIMIT,
        );
        heard = alarm.ear.melody(before);
    }
}

fn late_speech_that_sounds_when_the_timer_ends_holds_the_alarm_for_30_s() {
    let late = engine(Duration::from_millis(5500), 40_000);
    let alarm = Alarm::new(vec![origin(late.addr)], patient());
    say(&alarm, late.addr);
    pause(6000);
    assert!(alarm.ear.speech.lock().unwrap().is_some());
    ring(&alarm.timers);
    let due = due_pass(&alarm.timers, None);
    pause(29_000);
    alarm.pass_between(
        0,
        due,
        "late speech",
        Duration::from_secs(30),
        Duration::from_millis(30_500),
    );
}

fn speech_that_would_sound_after_8_s_loses_to_a_timer_due_before_it() {
    for (ends, least, most) in [
        (3000, Duration::from_millis(1700), PASS_LIMIT),
        (
            4000,
            Duration::from_millis(500),
            Duration::from_millis(1600),
        ),
        (7000, Duration::ZERO, SOON),
    ] {
        let late = engine(Duration::from_secs(8), 300);
        let alarm = Alarm::new(vec![origin(late.addr)], patient());
        let speech = say(&alarm, late.addr);
        pause(ends);
        let rang = Instant::now();
        ring(&alarm.timers);
        alarm.pass_between(0, rang, &format!("timer due after {ends} ms"), least, most);
        assert_eq!(speech.played(), Some(false));
        assert!(alarm.ear.speech.lock().unwrap().is_none());
    }
}

fn speech_that_starts_just_after_5_s_of_silence_does_not_hold_the_alarm() {
    let late = engine(Duration::from_millis(5120), 10_000);
    let alarm = Alarm::new(vec![origin(late.addr)], patient());
    let said = Instant::now();
    let speech = say(&alarm, late.addr);
    thread::sleep((said + Duration::from_millis(4960)).saturating_duration_since(Instant::now()));
    let rang = Instant::now();
    ring(&alarm.timers);
    alarm.pass_between(0, rang, "speech just after 5 s", Duration::ZERO, SOON);
    assert_eq!(speech.played(), Some(false));
    assert!(alarm.ear.speech.lock().unwrap().is_none());
}

fn speech_does_not_begin_to_sound_after_the_deadline_of_the_pass() {
    let speech = engine(Duration::ZERO, 100);
    let alarm = Alarm::new(vec![origin(speech.addr)], patient());
    let past = Instant::now() - Duration::from_secs(3);
    let expired = Some(Pass {
        due: past,
        held: past,
    });
    let heard = |alarm: &Alarm| {
        let done = say(alarm, speech.addr);
        let started = Instant::now();
        while done.played().is_none() {
            assert!(started.elapsed() < Duration::from_secs(5));
            pause(5);
        }
        done.played() == Some(true)
    };
    alarm.player.arm(1, expired);
    assert!(!heard(&alarm));
    assert!(alarm.ear.speech.lock().unwrap().is_none());
    alarm.player.arm(3, None);
    assert!(heard(&alarm));
    alarm.player.arm(2, expired);
    assert!(heard(&alarm), "a late deadline was taken");
}

fn the_alarm_gets_a_third_worker_when_two_are_still_ending() {
    let audible = engine(Duration::ZERO, 2000);
    let source = hanging(false);
    let alarm = Alarm::new(vec![origin(audible.addr), origin(source.addr)], patient());
    alarm.ear.stalled.store(true, Ordering::SeqCst);
    say(&alarm, audible.addr);
    let started = Instant::now();
    while alarm.ear.speech.lock().unwrap().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        pause(5);
    }
    say(&alarm, source.addr);
    pause(6000);
    let before = alarm.player.generation();
    let rang = Instant::now();
    ring(&alarm.timers);
    while alarm.player.generation() == before && rang.elapsed() < Duration::from_secs(1) {
        pause(5);
    }
    let admitted = alarm.player.generation() != before;
    let third = alarm
        .player
        .speak(&[&url_of(source.addr)], Order::now(), ticket().completion());
    alarm.ear.stalled.store(false, Ordering::SeqCst);
    assert!(admitted, "the alarm got no worker");
    assert!(third.is_err(), "speech took the alarm's worker");
}

fn messages_behind_a_stop_do_not_put_off_the_due_alarm() {
    let audible = engine(Duration::ZERO, 4000);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.ear.stalled.store(true, Ordering::SeqCst);
    say(&alarm, audible.addr);
    let started = Instant::now();
    while alarm.ear.speech.lock().unwrap().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5), "no speech");
        pause(1);
    }
    alarm.player.stop();
    ring(&alarm.timers);
    let due = due_pass(&alarm.timers, None);
    alarm.record.accepted(0);
    for turn in 0..20 {
        assert_eq!(
            message_to(&alarm, audible.addr, turn % 2 == 0),
            Err(ALARM_FIRST.into())
        );
        pause(5);
    }
    alarm.ear.stalled.store(false, Ordering::SeqCst);
    let waited = heard_after(&alarm, due, 0, "messages behind a stop");
    assert!(waited <= Duration::from_secs(1), "{waited:?}");
    assert_eq!(alarm.passes(), [0]);
}

fn message_to(alarm: &Alarm, addr: SocketAddr, cued: bool) -> Result<(), String> {
    let url = url_of(addr);
    if cued {
        Playback::announce(&*alarm.player, &url, Order::now())
    } else {
        alarm
            .player
            .speak(&[&url], Order::now(), ticket().completion())
            .map(drop)
    }
}

fn collisions_on_both_sides_of_the_deadline(cued: bool) {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    alarm.door(false);
    ring(&alarm.timers);
    let due = due_pass(&alarm.timers, None);
    alarm.at_door(1);
    message_to(&alarm, source.addr, cued).expect("a message before the deadline was refused");
    alarm.at_door(2);
    let late = message_to(&alarm, source.addr, cued);
    alarm.door(true);
    alarm.pass_after_due(0, due, "collisions");
    assert!(late.is_err(), "a message was taken after the deadline");
    assert_eq!(alarm.passes(), [0, 0]);
}

fn colliding_answers_do_not_hold_the_alarm() {
    collisions_on_both_sides_of_the_deadline(false);
}

fn colliding_announcements_do_not_hold_the_alarm() {
    collisions_on_both_sides_of_the_deadline(true);
}

fn a_message_that_replaces_an_unheard_melody_is_heard_and_the_same_pass_follows() {
    let audible = engine(Duration::from_millis(300), 500);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.door(false);
    ring(&alarm.timers);
    alarm.at_door(1);
    let done = say(&alarm, audible.addr);
    alarm.door(true);
    let heard = alarm.ear.melody(0);
    assert_eq!(done.played(), Some(true));
    assert!(
        alarm
            .ear
            .speech
            .lock()
            .unwrap()
            .is_some_and(|speech| speech < heard)
    );
    assert_eq!(alarm.passes(), [0, 0]);
}

fn the_start_is_told_within_one_piece_of_the_output() {
    let alarm = Alarm::new(Vec::new(), patient());
    ring(&alarm.timers);
    alarm.ear.melody(0);
    assert_eq!(alarm.ear.told.load(Ordering::SeqCst), PLAYING_BYTES);
}

fn a_melody_cut_after_its_start_counts() {
    let audible = engine(Duration::ZERO, 300);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    ring(&alarm.timers);
    let first = alarm.ear.melody(0);
    due_pass(&alarm.timers, Some(first));
    let done = say(&alarm, audible.addr);
    alarm.ear.melody(1);
    assert_eq!(done.played(), Some(true));
    assert_eq!(alarm.passes(), [0, 1]);
}

fn a_failed_melody_counts_and_does_not_spin() {
    let alarm = Alarm::new(Vec::new(), patient());
    alarm.ear.broken.store(true, Ordering::SeqCst);
    let rang = Instant::now();
    ring(&alarm.timers);
    alarm.at_door(1);
    alarm.ear.broken.store(false, Ordering::SeqCst);
    alarm.ear.melody(0);
    assert!(rang.elapsed() >= chime::length(Sound::Finished(0)));
    assert_eq!(alarm.passes(), [0, 1]);
}

fn a_blocked_first_write_does_not_hold_the_shutdown() {
    let alarm = Alarm::new(Vec::new(), patient());
    alarm.door(false);
    ring(&alarm.timers);
    alarm.at_door(1);
    alarm.timers.close();
    alarm.player.close();
    let limit = Instant::now() + Duration::from_secs(2);
    assert!(alarm.player.wait_closed(limit));
    assert!(alarm.timers.wait_closed(limit));
}

fn an_open_microphone_keeps_the_unheard_pass_due_and_its_answer_is_heard() {
    let audible = engine(Duration::from_millis(300), 500);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.door(false);
    ring(&alarm.timers);
    alarm.at_door(1);
    alarm.microphone(true);
    alarm.door(true);
    pause(1000);
    assert_eq!(alarm.ear.melodies(), 0);
    alarm.microphone(false);
    let done = say(&alarm, audible.addr);
    let heard = alarm.ear.melody(0);
    assert_eq!(done.played(), Some(true));
    assert!(
        alarm
            .ear
            .speech
            .lock()
            .unwrap()
            .is_some_and(|speech| speech < heard)
    );
    assert!(alarm.passes().iter().all(|&pass| pass == 0));
}

fn what_ends_the_ringing_ends_an_unheard_pass() {
    for by in 0..3 {
        let alarm = Alarm::new(Vec::new(), patient());
        alarm.door(false);
        ring(&alarm.timers);
        alarm.at_door(1);
        match by {
            0 => {
                alarm.timers.dismiss(timers::Dismissal::Console);
            }
            1 => alarm.timers.gate(false),
            _ => {
                let cancelled = message(2, "a", "", 0, 0, false);
                alarm
                    .timers
                    .receive(timers::decode(&cancelled).unwrap().unwrap());
            }
        }
        pause(100);
        alarm.door(true);
        pause(800);
        assert_eq!(alarm.ear.melodies(), 0, "ending {by}");
        assert_eq!(alarm.passes(), [0], "ending {by}");
        if by == 1 {
            alarm.timers.gate(true);
            ring(&alarm.timers);
            alarm.ear.melody(0);
            assert_eq!(alarm.passes(), [0, 0]);
        }
    }
}

fn a_second_timer_keeps_the_unheard_pass() {
    let alarm = Alarm::new(Vec::new(), patient());
    alarm.door(false);
    ring(&alarm.timers);
    alarm.at_door(1);
    let second = message(3, "b", "", 0, 0, false);
    alarm
        .timers
        .receive(timers::decode(&second).unwrap().unwrap());
    pause(500);
    alarm.door(true);
    alarm.ear.melody(0);
    assert_eq!(alarm.passes(), [0]);
}

fn protected(alarm: &Alarm, insist: bool, held: Duration, due: Duration) {
    let now = Instant::now();
    alarm.player.arm(
        1,
        Some(Pass {
            held: now - held,
            due: now - due,
        }),
    );
    alarm.door(false);
    alarm
        .player
        .chime(Sound::Finished(0), insist, false)
        .unwrap();
    alarm.at_door(1);
}

fn refused(alarm: &Alarm, addr: SocketAddr) {
    let generation = alarm.player.generation();
    assert!(message_to(alarm, addr, false).is_err(), "speak");
    assert!(message_to(alarm, addr, true).is_err(), "announce");
    assert_eq!(alarm.player.generation(), generation);
    alarm.door(true);
    alarm.ear.melody(0);
}

fn a_bare_player(source: &Hanging) -> Alarm {
    let alarm = silent_alarm(source);
    alarm.timers.close();
    alarm
}

fn a_message_is_refused_from_2_s_after_the_pass_is_held() {
    let source = hanging(false);
    let early = a_bare_player(&source);
    protected(&early, false, Duration::from_millis(1000), Duration::ZERO);
    message_to(&early, source.addr, false).expect("refused before the deadline");
    let late = a_bare_player(&source);
    protected(&late, false, Duration::from_millis(1500), Duration::ZERO);
    pause(600);
    refused(&late, source.addr);
}

fn a_message_is_refused_from_30_s_after_the_pass_is_due() {
    let source = hanging(false);
    let alarm = a_bare_player(&source);
    protected(&alarm, false, Duration::ZERO, Duration::from_millis(29_800));
    pause(300);
    refused(&alarm, source.addr);
}

fn a_melody_that_insists_is_protected_from_its_start() {
    let source = hanging(false);
    let alarm = a_bare_player(&source);
    protected(&alarm, true, Duration::ZERO, Duration::ZERO);
    refused(&alarm, source.addr);
}

fn a_melody_admitted_after_5_s_of_silence_is_protected_from_its_start() {
    let source = hanging(false);
    let alarm = a_bare_player(&source);
    message_to(&alarm, source.addr, false).unwrap();
    pause(5100);
    protected(&alarm, false, Duration::ZERO, Duration::ZERO);
    refused(&alarm, source.addr);
}

fn a_message_right_after_the_melody_has_started_is_heard() {
    let audible = engine(Duration::ZERO, 300);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.timers.close();
    protected(&alarm, true, Duration::from_secs(3), Duration::from_secs(3));
    alarm.door(true);
    alarm.ear.melody(0);
    pause(50);
    let done = say(&alarm, audible.addr);
    let started = Instant::now();
    while done.played().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        pause(5);
    }
    assert_eq!(done.played(), Some(true));
}

fn heard_after(alarm: &Alarm, from: Instant, index: usize, what: &str) -> Duration {
    while alarm.ear.melodies() <= index {
        assert!(
            from.elapsed() < Duration::from_secs(45),
            "{what}: no melody"
        );
        pause(2);
    }
    let waited = alarm.ear.melody(index).saturating_duration_since(from);
    eprintln!("THIRD {what}: {} ms", waited.as_millis());
    waited
}

fn replaced_before_its_worker_runs(speech_ms: usize, what: &str) -> Duration {
    let silent = hanging(false);
    let audible = engine(Duration::ZERO, speech_ms);
    let alarm = Alarm::new(vec![origin(silent.addr), origin(audible.addr)], patient());
    alarm.door.hold.store(2, Ordering::SeqCst);
    ring(&alarm.timers);
    let due = due_pass(&alarm.timers, None);
    alarm.door.entered();
    if speech_ms == 0 {
        say(&alarm, silent.addr);
        silent.asked();
    } else {
        say(&alarm, audible.addr);
        let started = Instant::now();
        while alarm.ear.speech.lock().unwrap().is_none() {
            assert!(started.elapsed() < Duration::from_secs(5), "no speech");
            pause(1);
        }
    }
    alarm.door.release();
    heard_after(&alarm, due, 0, what)
}

fn a_melody_replaced_before_its_worker_runs_comes_back_over_a_silent_message() {
    let waited = replaced_before_its_worker_runs(0, "a silent message first");
    assert!(waited <= PASS_LIMIT, "{waited:?}");
    assert!(
        waited >= ALARM_WAIT - Duration::from_millis(100),
        "{waited:?}"
    );
}

fn a_melody_replaced_before_its_worker_runs_is_not_held_by_speech_past_30_s() {
    let waited = replaced_before_its_worker_runs(40_000, "40 s of speech first");
    assert!(
        waited >= Duration::from_secs(30) && waited <= Duration::from_millis(30_500),
        "{waited:?}"
    );
}

fn a_melody_replaced_behind_fading_media_is_tried_again() {
    let music = engine(Duration::ZERO, 30_000);
    let silent = hanging(false);
    let alarm = Alarm::new(vec![origin(music.addr), origin(silent.addr)], patient());
    Playback::play(&*alarm.player, &url_of(music.addr), Order::now()).unwrap();
    let started = Instant::now();
    while alarm.ear.speech.lock().unwrap().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5), "no media");
        pause(1);
    }
    pause(300);
    alarm.ear.stalled.store(true, Ordering::SeqCst);
    ring(&alarm.timers);
    let due = due_pass(&alarm.timers, None);
    alarm.record.accepted(0);
    say(&alarm, silent.addr);
    while alarm.passes().len() < 2 && due.elapsed() < Duration::from_secs(4) {
        pause(2);
    }
    let again = alarm.passes();
    alarm.ear.stalled.store(false, Ordering::SeqCst);
    let released = Instant::now();
    let waited = heard_after(
        &alarm,
        released,
        0,
        "behind media, after the output is free",
    );
    assert_eq!(again, [0, 0], "no second try while the output was held");
    assert!(waited <= SOON, "{waited:?}");
}

fn an_interrupted_melody_is_told_before_its_worker_runs() {
    let silent = hanging(false);
    let alarm = silent_alarm(&silent);
    alarm.door.hold.store(2, Ordering::SeqCst);
    ring(&alarm.timers);
    alarm.door.entered();
    alarm.microphone(true);
    alarm.microphone(false);
    say(&alarm, silent.addr);
    silent.asked();
    let opened = Instant::now();
    alarm.door.release();
    let waited = heard_after(&alarm, opened, 0, "interrupted, then replaced");
    assert!(
        waited >= ALARM_WAIT - Duration::from_millis(100) && waited <= PASS_LIMIT,
        "{waited:?}"
    );
}

struct Buffered(usize);

const THRESHOLD_BYTES: usize = 30_720;

impl Sink for Buffered {
    fn begin(&mut self, _: Format) {
        self.0 = 0;
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        self.0 += pcm.len();
        if self.0 > THRESHOLD_BYTES {
            thread::sleep(Duration::from_micros(
                pcm.len() as u64 * 1_000_000 / 384_000,
            ));
        }
        !cancel.load(Ordering::SeqCst)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        !cancel.load(Ordering::SeqCst)
    }

    fn started(&mut self) -> bool {
        self.0 >= THRESHOLD_BYTES
    }
}

fn frames_at(first: Duration, every: Option<Duration>) -> Hanging {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(48_000, 1, None));
        thread::sleep(first);
        let frame = 1000i16.to_le_bytes();
        let _ = stream.write_all(&frame);
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(40) {
            thread::sleep(every.unwrap_or(Duration::from_secs(40)));
            if every.is_some() {
                let _ = stream.write_all(&frame);
            }
        }
    });
    Hanging {
        addr,
        done: Arc::default(),
        asked: Arc::default(),
    }
}

fn a_frame_the_output_cannot_play_yet(first: u64, every: Option<u64>, what: &str) {
    let source = frames_at(
        Duration::from_millis(first),
        every.map(Duration::from_millis),
    );
    let alarm = Alarm::with(vec![origin(source.addr)], patient(), |_, output| {
        Box::new(crate::dl2::Dl2::new(Buffered(0), output))
    });
    let said = Instant::now();
    let speech = say(&alarm, source.addr);
    thread::sleep((said + Duration::from_millis(6100)).saturating_duration_since(Instant::now()));
    let rang = Instant::now();
    ring(&alarm.timers);
    let heard = loop {
        if let Some(&heard) = alarm.record.begun.lock().unwrap().first() {
            break heard;
        }
        assert!(
            rang.elapsed() < Duration::from_secs(45),
            "{what}: no melody"
        );
        pause(2);
    };
    let waited = heard.saturating_duration_since(rang);
    eprintln!("THIRD {what}: {} ms", waited.as_millis());
    assert!(waited <= Duration::from_millis(400), "{waited:?}");
    assert_eq!(speech.played(), Some(false));
}

fn one_frame_through_dl2_does_not_hold_the_alarm() {
    a_frame_the_output_cannot_play_yet(6000, None, "one frame at 6 s through DL2");
}

fn a_frame_every_4_s_through_dl2_does_not_hold_the_alarm() {
    a_frame_the_output_cannot_play_yet(4000, Some(4000), "a frame every 4 s through DL2");
}

fn a_publication_held_back_does_not_let_late_speech_hold_the_alarm() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (sound, held) = std::sync::mpsc::channel::<()>();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(48_000, 1, None));
        let _ = held.recv_timeout(Duration::from_secs(30));
        let _ = stream.write_all(&1000i16.to_le_bytes().repeat(48_000));
        let _ = held.recv_timeout(Duration::from_secs(40));
    });
    let alarm = Alarm::new(vec![origin(addr)], patient());
    ring(&alarm.timers);
    let first = alarm.ear.melody(0);
    let due = due_pass(&alarm.timers, Some(first));
    alarm.command(true);
    pause(200);
    alarm.record.late.store(true, Ordering::SeqCst);
    say(&alarm, addr);
    thread::sleep((due + Duration::from_millis(50)).saturating_duration_since(Instant::now()));
    let _ = sound.send(());
    pause(300);
    alarm.record.late.store(false, Ordering::SeqCst);
    let waited = heard_after(&alarm, due, 1, "second pass, publication held back");
    assert!(waited <= Duration::from_secs(1), "{waited:?}");
}

fn a_short_clip_is_heard_and_reported_as_played() {
    let audible = engine(Duration::ZERO, 50);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    let done = say(&alarm, audible.addr);
    let started = Instant::now();
    while done.played().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        pause(5);
    }
    assert_eq!(done.played(), Some(true));
    assert!(alarm.ear.speech.lock().unwrap().is_some());
}

fn the_wake_word_stays_closed_before_the_output_starts() {
    let audible = engine(Duration::ZERO, 2000);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.ear.stalled.store(true, Ordering::SeqCst);
    say(&alarm, audible.addr);
    let started = Instant::now();
    while alarm.ear.speech.lock().unwrap().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        pause(1);
    }
    let hearing = alarm.player.hearing();
    alarm.ear.stalled.store(false, Ordering::SeqCst);
    assert_eq!(hearing, None);
}

fn a_started_melody_clears_only_the_pass_it_was_accepted_under() {
    let audible = engine(Duration::ZERO, 300);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.timers.close();
    protected(&alarm, true, Duration::ZERO, Duration::ZERO);
    let past = Instant::now() - Duration::from_secs(3);
    alarm.player.arm(
        2,
        Some(Pass {
            due: past,
            held: past,
        }),
    );
    alarm.door(true);
    alarm.ear.melody(0);
    pause(100);
    let done = say(&alarm, audible.addr);
    let started = Instant::now();
    while done.played().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        pause(5);
    }
    assert_eq!(done.played(), Some(false), "the newer pass was cleared");
}

fn a_pass_that_was_overdue_when_the_speech_began_takes_the_output() {
    let late = engine(Duration::from_millis(5200), 20_000);
    let alarm = Alarm::new(vec![origin(late.addr)], patient());
    alarm.timers.close();
    say(&alarm, late.addr);
    let started = Instant::now();
    let began = loop {
        if let Some(began) = *alarm.ear.speech.lock().unwrap() {
            break began;
        }
        assert!(started.elapsed() < Duration::from_secs(8), "no speech");
        pause(1);
    };
    pause(400);
    let chime = |revision, due| {
        alarm.player.arm(revision, Some(Pass { due, held: due }));
        alarm.player.chime(Sound::Finished(0), false, false)
    };
    let after = chime(1, Instant::now());
    assert_eq!(
        after.map_err(|declined| declined.speech),
        Err(Speech::Sounding)
    );
    let before = chime(2, began - Duration::from_secs(1));
    assert!(before.is_ok(), "{before:?}");
}

fn late_first_check(accepted_ms: u64, began_ms: u64) {
    let source = engine(Duration::ZERO, 10_000);
    let alarm = a_bare_player(&source);
    let (mut wake, waker) = std::os::unix::net::UnixStream::pair().unwrap();
    wake.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let ticket = Ticket::new(Arc::new(waker));
    let id = alarm
        .player
        .speak(&[&url_of(source.addr)], Order::now(), ticket.completion())
        .unwrap();
    timers::tests::wait("speech playing", || {
        alarm.player.shared.lock().audible.is_some()
    });
    assert_eq!(alarm.player.hearing(), None);
    let origin = Instant::now() - Duration::from_secs(13);
    {
        let mut state = alarm.player.shared.lock();
        assert_eq!(state.audible.unwrap().0, id);
        state.hushed = Some(origin + Duration::from_millis(accepted_ms));
        state.audible = Some((id, origin + Duration::from_millis(began_ms)));
    }
    let pass = timers::tests::late_first_pass(origin);
    alarm.player.arm(1, Some(pass));
    alarm
        .player
        .chime(Sound::Finished(0), false, false)
        .unwrap();
    alarm.ear.melody(0);
    assert_eq!(alarm.player.hearing(), None);
    timers::tests::wait("speech replaced", || ticket.played().is_some());
    assert_eq!(ticket.played(), Some(false));
    let last_write = *alarm.ear.speech.lock().unwrap();
    alarm.microphone(true);
    tests::wait_quiet(&alarm.player);
    assert_eq!(*alarm.ear.speech.lock().unwrap(), last_write);
    assert_eq!(ticket.played(), Some(false));
    assert_eq!(
        alarm
            .player
            .chime(Sound::Finished(1), true, false)
            .unwrap_err()
            .speech,
        Speech::Input
    );
    drop(ticket);
    let mut reports = Vec::new();
    wake.read_to_end(&mut reports).unwrap();
    assert_eq!(reports, [0]);
}

#[test]
fn speech_after_the_first_deadline_loses_even_if_the_check_is_late() {
    late_first_check(10_000, 12_100);
}

#[test]
fn known_limit_an_answer_after_a_command_that_ended_before_the_first_check_is_cut() {
    late_first_check(12_500, 12_800);
}

#[test]
fn a_command_seen_at_the_first_check_protects_the_answer_before_rearming() {
    let source = engine(Duration::ZERO, 300);
    let alarm = a_bare_player(&source);
    let pass = timers::tests::late_first_pass(Instant::now() - Duration::from_secs(13));
    alarm.player.arm(1, Some(pass));
    let observed = alarm.player.hold(1).unwrap();
    let refusal = alarm
        .player
        .chime(Sound::Finished(0), false, true)
        .unwrap_err();
    assert_eq!(refusal.speech, Speech::None);
    let held = alarm.player.shared.lock().armed.1.unwrap();
    assert_eq!(held.due, pass.due);
    assert_eq!(held.held, observed);
    assert!(held.overdue(Duration::from_secs(5), held.held));
    assert!(held.overdue(Duration::ZERO, pass.due + INSIST));
    let ticket = say(&alarm, source.addr);
    tests::wait_quiet(&alarm.player);
    assert_eq!(ticket.played(), Some(true));
}

#[test]
fn a_late_command_refusal_cannot_change_a_newer_pass_or_a_dismissal() {
    let alarm = Alarm::new(Vec::new(), patient());
    alarm.timers.close();
    let pass = timers::tests::late_first_pass(Instant::now() - Duration::from_secs(13));
    for (revision, current) in [(2, Some(pass)), (3, None)] {
        alarm.player.arm(revision, current);
        assert_eq!(alarm.player.hold(1), None);
        assert!(alarm.player.chime(Sound::Finished(0), false, true).is_err());
        assert_eq!(alarm.player.shared.lock().armed, (revision, current));
    }
}

fn spoken(alarm: &Alarm) {
    let started = Instant::now();
    while alarm.ear.speech.lock().unwrap().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5), "no speech");
        pause(1);
    }
}

fn speech_whose_start_crosses_the_deadline_loses() {
    let audible = engine(Duration::ZERO, 1000);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.timers.close();
    alarm.ear.stalled.store(true, Ordering::SeqCst);
    let done = say(&alarm, audible.addr);
    spoken(&alarm);
    let past = Instant::now() - Duration::from_secs(3);
    alarm.player.arm(
        1,
        Some(Pass {
            due: past,
            held: past,
        }),
    );
    alarm.ear.stalled.store(false, Ordering::SeqCst);
    let started = Instant::now();
    while done.played().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        pause(5);
    }
    assert_eq!(done.played(), Some(false));
}

fn a_clip_shorter_than_the_start_of_the_output_counts_at_its_end() {
    let audible = engine(Duration::ZERO, 50);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.timers.close();
    alarm.ear.draining.store(true, Ordering::SeqCst);
    say(&alarm, audible.addr);
    spoken(&alarm);
    pause(200);
    let now = Instant::now();
    alarm.player.arm(
        1,
        Some(Pass {
            due: now,
            held: now,
        }),
    );
    let declined = alarm.player.chime(Sound::Finished(0), false, false);
    alarm.ear.draining.store(false, Ordering::SeqCst);
    assert_eq!(
        declined.map_err(|declined| declined.speech),
        Err(Speech::Sounding)
    );
}

fn speech_is_told_within_one_piece_of_the_output() {
    let audible = engine(Duration::ZERO, 1000);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.ear.needed.store(8200, Ordering::SeqCst);
    let done = say(&alarm, audible.addr);
    let started = Instant::now();
    while done.played().is_none() {
        assert!(started.elapsed() < Duration::from_secs(5));
        pause(5);
    }
    let spoke = alarm.ear.spoke.load(Ordering::SeqCst);
    assert!((8200..8200 + 480).contains(&spoke), "{spoke}");
}

fn a_pass_that_was_only_due_when_the_speech_began_waits_for_it() {
    let audible = engine(Duration::ZERO, 20_000);
    let alarm = Alarm::new(vec![origin(audible.addr)], patient());
    alarm.timers.close();
    say(&alarm, audible.addr);
    spoken(&alarm);
    let began = Instant::now();
    pause(5500);
    let due = began - Duration::from_millis(100);
    alarm.player.arm(
        1,
        Some(Pass {
            due,
            held: Instant::now(),
        }),
    );
    let declined = alarm.player.chime(Sound::Finished(0), false, false);
    assert_eq!(
        declined.map_err(|declined| declined.speech),
        Err(Speech::Sounding)
    );
}

pub(crate) fn side_by_side(cases: &[(&str, fn())]) {
    thread::scope(|scope| {
        let running: Vec<_> = cases
            .iter()
            .map(|&(name, case)| {
                let thread = thread::Builder::new().name(name.into());
                (name, thread.spawn_scoped(scope, case).unwrap())
            })
            .collect();
        let failed: Vec<_> = running
            .into_iter()
            .filter_map(|(name, running)| running.join().err().map(|_| name))
            .collect();
        assert!(failed.is_empty(), "failed: {failed:?}");
    });
}

const LATER_CASES: Duration = Duration::from_secs(10);

#[test]
fn alarm_cases_that_wait_in_real_time() {
    melodies();
    let cases: [(&str, fn()); 41] = [
        (
            "the_start_is_told_within_one_piece_of_the_output",
            the_start_is_told_within_one_piece_of_the_output,
        ),
        (
            "an_alarm_replaces_speech_without_sound_in_time",
            an_alarm_replaces_speech_without_sound_in_time,
        ),
        (
            "a_ringing_alarm_comes_back_in_time_over_speech_without_sound",
            a_ringing_alarm_comes_back_in_time_over_speech_without_sound,
        ),
        (
            "messages_every_half_second_do_not_add_up_before_the_alarm",
            messages_every_half_second_do_not_add_up_before_the_alarm,
        ),
        (
            "messages_every_second_and_a_half_do_not_add_up_before_the_alarm",
            messages_every_second_and_a_half_do_not_add_up_before_the_alarm,
        ),
        (
            "messages_every_half_second_do_not_add_up_while_the_alarm_rings",
            messages_every_half_second_do_not_add_up_while_the_alarm_rings,
        ),
        (
            "messages_every_second_and_a_half_do_not_add_up_while_the_alarm_rings",
            messages_every_second_and_a_half_do_not_add_up_while_the_alarm_rings,
        ),
        (
            "speech_that_sounds_is_left_alone_and_the_silence_after_it_is_not",
            speech_that_sounds_is_left_alone_and_the_silence_after_it_is_not,
        ),
        (
            "a_media_stop_ends_silent_speech_and_not_the_due_alarm",
            a_media_stop_ends_silent_speech_and_not_the_due_alarm,
        ),
        (
            "an_answer_3_s_after_the_timer_is_heard_up_to_1_5_s_to_its_first_sound",
            an_answer_3_s_after_the_timer_is_heard_up_to_1_5_s_to_its_first_sound,
        ),
        (
            "an_answer_1_s_after_the_timer_is_heard_up_to_1_5_s_to_its_first_sound",
            an_answer_1_s_after_the_timer_is_heard_up_to_1_5_s_to_its_first_sound,
        ),
        (
            "an_announcement_after_its_chime_is_heard_up_to_1_5_s_to_its_first_sound",
            an_announcement_after_its_chime_is_heard_up_to_1_5_s_to_its_first_sound,
        ),
        (
            "an_answer_3_s_after_the_timer_with_300_ms_to_its_first_sound_is_heard",
            an_answer_3_s_after_the_timer_with_300_ms_to_its_first_sound_is_heard,
        ),
        (
            "rows_with_cues_and_with_messages_that_fail_do_not_add_up",
            rows_with_cues_and_with_messages_that_fail_do_not_add_up,
        ),
        (
            "sounding_and_silent_messages_in_turn_hold_the_alarm_for_30_s_and_no_longer",
            sounding_and_silent_messages_in_turn_hold_the_alarm_for_30_s_and_no_longer,
        ),
        (
            "only_an_open_microphone_holds_the_alarm_after_30_s",
            only_an_open_microphone_holds_the_alarm_after_30_s,
        ),
        (
            "an_open_microphone_moves_the_start_of_the_2_s",
            an_open_microphone_moves_the_start_of_the_2_s,
        ),
        (
            "mute_and_unmute_start_the_pass_again_and_a_second_timer_does_not",
            mute_and_unmute_start_the_pass_again_and_a_second_timer_does_not,
        ),
        (
            "speech_silent_for_4_9_s_at_the_due_time_loses_at_5_s",
            speech_silent_for_4_9_s_at_the_due_time_loses_at_5_s,
        ),
        (
            "a_cut_melody_comes_back_at_most_one_retry_after_its_time",
            a_cut_melody_comes_back_at_most_one_retry_after_its_time,
        ),
        (
            "an_alarm_older_than_30_s_rings_again_after_each_cut",
            an_alarm_older_than_30_s_rings_again_after_each_cut,
        ),
        (
            "late_speech_that_sounds_when_the_timer_ends_holds_the_alarm_for_30_s",
            late_speech_that_sounds_when_the_timer_ends_holds_the_alarm_for_30_s,
        ),
        (
            "speech_that_would_sound_after_8_s_loses_to_a_timer_due_before_it",
            speech_that_would_sound_after_8_s_loses_to_a_timer_due_before_it,
        ),
        (
            "speech_that_starts_just_after_5_s_of_silence_does_not_hold_the_alarm",
            speech_that_starts_just_after_5_s_of_silence_does_not_hold_the_alarm,
        ),
        (
            "speech_does_not_begin_to_sound_after_the_deadline_of_the_pass",
            speech_does_not_begin_to_sound_after_the_deadline_of_the_pass,
        ),
        (
            "messages_behind_a_stop_do_not_put_off_the_due_alarm",
            messages_behind_a_stop_do_not_put_off_the_due_alarm,
        ),
        (
            "the_alarm_gets_a_third_worker_when_two_are_still_ending",
            the_alarm_gets_a_third_worker_when_two_are_still_ending,
        ),
        (
            "colliding_answers_do_not_hold_the_alarm",
            colliding_answers_do_not_hold_the_alarm,
        ),
        (
            "colliding_announcements_do_not_hold_the_alarm",
            colliding_announcements_do_not_hold_the_alarm,
        ),
        (
            "a_message_that_replaces_an_unheard_melody_is_heard_and_the_same_pass_follows",
            a_message_that_replaces_an_unheard_melody_is_heard_and_the_same_pass_follows,
        ),
        (
            "a_melody_cut_after_its_start_counts",
            a_melody_cut_after_its_start_counts,
        ),
        (
            "a_failed_melody_counts_and_does_not_spin",
            a_failed_melody_counts_and_does_not_spin,
        ),
        (
            "a_blocked_first_write_does_not_hold_the_shutdown",
            a_blocked_first_write_does_not_hold_the_shutdown,
        ),
        (
            "an_open_microphone_keeps_the_unheard_pass_due_and_its_answer_is_heard",
            an_open_microphone_keeps_the_unheard_pass_due_and_its_answer_is_heard,
        ),
        (
            "what_ends_the_ringing_ends_an_unheard_pass",
            what_ends_the_ringing_ends_an_unheard_pass,
        ),
        (
            "a_second_timer_keeps_the_unheard_pass",
            a_second_timer_keeps_the_unheard_pass,
        ),
        (
            "a_message_is_refused_from_2_s_after_the_pass_is_held",
            a_message_is_refused_from_2_s_after_the_pass_is_held,
        ),
        (
            "a_message_is_refused_from_30_s_after_the_pass_is_due",
            a_message_is_refused_from_30_s_after_the_pass_is_due,
        ),
        (
            "a_melody_that_insists_is_protected_from_its_start",
            a_melody_that_insists_is_protected_from_its_start,
        ),
        (
            "a_melody_admitted_after_5_s_of_silence_is_protected_from_its_start",
            a_melody_admitted_after_5_s_of_silence_is_protected_from_its_start,
        ),
        (
            "a_message_right_after_the_melody_has_started_is_heard",
            a_message_right_after_the_melody_has_started_is_heard,
        ),
    ];
    let later: [(&str, fn()); 15] = [
        (
            "a_pass_that_was_only_due_when_the_speech_began_waits_for_it",
            a_pass_that_was_only_due_when_the_speech_began_waits_for_it,
        ),
        (
            "speech_whose_start_crosses_the_deadline_loses",
            speech_whose_start_crosses_the_deadline_loses,
        ),
        (
            "a_clip_shorter_than_the_start_of_the_output_counts_at_its_end",
            a_clip_shorter_than_the_start_of_the_output_counts_at_its_end,
        ),
        (
            "speech_is_told_within_one_piece_of_the_output",
            speech_is_told_within_one_piece_of_the_output,
        ),
        (
            "a_melody_replaced_before_its_worker_runs_comes_back_over_a_silent_message",
            a_melody_replaced_before_its_worker_runs_comes_back_over_a_silent_message,
        ),
        (
            "a_melody_replaced_before_its_worker_runs_is_not_held_by_speech_past_30_s",
            a_melody_replaced_before_its_worker_runs_is_not_held_by_speech_past_30_s,
        ),
        (
            "a_melody_replaced_behind_fading_media_is_tried_again",
            a_melody_replaced_behind_fading_media_is_tried_again,
        ),
        (
            "an_interrupted_melody_is_told_before_its_worker_runs",
            an_interrupted_melody_is_told_before_its_worker_runs,
        ),
        (
            "one_frame_through_dl2_does_not_hold_the_alarm",
            one_frame_through_dl2_does_not_hold_the_alarm,
        ),
        (
            "a_frame_every_4_s_through_dl2_does_not_hold_the_alarm",
            a_frame_every_4_s_through_dl2_does_not_hold_the_alarm,
        ),
        (
            "a_publication_held_back_does_not_let_late_speech_hold_the_alarm",
            a_publication_held_back_does_not_let_late_speech_hold_the_alarm,
        ),
        (
            "a_short_clip_is_heard_and_reported_as_played",
            a_short_clip_is_heard_and_reported_as_played,
        ),
        (
            "the_wake_word_stays_closed_before_the_output_starts",
            the_wake_word_stays_closed_before_the_output_starts,
        ),
        (
            "a_started_melody_clears_only_the_pass_it_was_accepted_under",
            a_started_melody_clears_only_the_pass_it_was_accepted_under,
        ),
        (
            "a_pass_that_was_overdue_when_the_speech_began_takes_the_output",
            a_pass_that_was_overdue_when_the_speech_began_takes_the_output,
        ),
    ];
    thread::scope(|scope| {
        scope.spawn(|| side_by_side(&cases));
        thread::sleep(LATER_CASES);
        side_by_side(&later);
    });
}

fn simulated_dl2(source: &Hanging) -> Alarm {
    Alarm::with(vec![origin(source.addr)], patient(), |_, output| {
        Box::new(crate::dl2::Dl2::new(SoftwareSink::default(), output))
    })
}

fn fragment_before_alarm(every: Option<Duration>) {
    let source = frames_at(Duration::from_secs(6), every);
    let alarm = simulated_dl2(&source);
    let (mut wake, waker) = std::os::unix::net::UnixStream::pair().unwrap();
    wake.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let ticket = Ticket::new(Arc::new(waker));
    let id = alarm
        .player
        .speak(&[&url_of(source.addr)], Order::now(), ticket.completion())
        .unwrap();
    thread::sleep(Duration::from_secs(6));
    timers::tests::wait("the first decoded frame", || alarm.player.generation() > id);
    pause(100);
    let due = Instant::now();
    ring(&alarm.timers);
    let heard = loop {
        if let Some(&heard) = alarm.record.begun.lock().unwrap().first() {
            break heard;
        }
        assert!(due.elapsed() < Duration::from_secs(35));
        pause(2);
    };
    let elapsed = heard.saturating_duration_since(due);
    eprintln!("software DL2 {every:?}: {elapsed:?}");
    assert!(elapsed <= SOON, "{elapsed:?}");
    timers::tests::wait("unplayed speech", || ticket.played().is_some());
    assert_eq!(ticket.played(), Some(false));
    drop(ticket);
    let mut reports = Vec::new();
    wake.read_to_end(&mut reports).unwrap();
    assert_eq!(reports, [0]);
    due_pass(&alarm.timers, Some(heard));
    assert_eq!(alarm.record.begun.lock().unwrap().len(), 1);
}

#[test]
fn software_dl2_one_frame_then_silence() {
    fragment_before_alarm(None);
}

#[test]
fn software_dl2_one_frame_then_more_fragments() {
    fragment_before_alarm(Some(Duration::from_secs(4)));
}

#[test]
fn software_dl2_plays_normal_speech_and_counts_the_melody() {
    let source = engine(Duration::ZERO, 300);
    let alarm = simulated_dl2(&source);
    let speech = say(&alarm, source.addr);
    timers::tests::wait("audible", || alarm.player.shared.lock().audible.is_some());
    ring(&alarm.timers);
    timers::tests::wait("played", || speech.played().is_some());
    assert_eq!(speech.played(), Some(true));
    timers::tests::wait("melody", || !alarm.record.begun.lock().unwrap().is_empty());
    let heard = alarm.record.begun.lock().unwrap()[0];
    due_pass(&alarm.timers, Some(heard));
    assert_eq!(alarm.record.begun.lock().unwrap().len(), 1);
}

#[test]
fn command_hold_never_moves_the_deadline_of_existing_silent_speech() {
    let source = hanging(false);
    let alarm = a_bare_player(&source);
    let now = Instant::now();
    let pass = Pass {
        due: now,
        held: now,
    };
    alarm.player.arm(1, Some(pass));
    let ticket = say(&alarm, source.addr);
    assert_eq!(alarm.player.hold(1), None);
    assert_eq!(alarm.player.shared.lock().armed, (1, Some(pass)));
    assert!(matches!(
        alarm
            .player
            .chime(Sound::Finished(0), false, true)
            .unwrap_err()
            .speech,
        Speech::Silent(_)
    ));
    assert_eq!(alarm.player.shared.lock().armed, (1, Some(pass)));
    assert_eq!(ticket.played(), None);
}

#[test]
fn command_hold_does_not_extend_thirty_seconds() {
    let alarm = Alarm::new(Vec::new(), patient());
    alarm.timers.close();
    let due = Instant::now() - INSIST;
    let pass = Pass { due, held: due };
    alarm.player.arm(1, Some(pass));
    assert_eq!(alarm.player.hold(1), None);
    assert_eq!(alarm.player.shared.lock().armed, (1, Some(pass)));
}
