use super::{tests::ticket, *};
use crate::{
    chime,
    http_source::{
        Limits,
        tests::{origin, serve},
    },
    proto::Message,
    speech::Ticket,
    timers::{self, ALARM_WAIT, Parts, Pass, RING_LIMIT, Sound, Timers, tests::message},
    wav::tests::header,
};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{Condvar, OnceLock},
};

pub(crate) const PASS_LIMIT: Duration = Duration::from_millis(2500);
const BYTES_PER_SECOND: u64 = 96_000;
const BETWEEN_PASSES: Duration = Duration::from_millis(3500);

#[derive(Default)]
pub(crate) struct Ear {
    starts: Mutex<Vec<Instant>>,
    stalled: AtomicBool,
    hold_next: AtomicBool,
    holding: AtomicBool,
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
    fn begin(&mut self, _: Format) {
        while self.0.hold_next.load(Ordering::SeqCst) {
            self.0.holding.store(true, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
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
        while self.0.stalled.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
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

#[derive(Default)]
struct Record {
    accepted: Mutex<Vec<(Instant, Instant)>>,
    messages: Mutex<Vec<Instant>>,
    changed: Condvar,
}

impl Record {
    fn message(&self) {
        self.messages.lock().unwrap().push(Instant::now());
    }

    fn message_since(&self, from: Instant) -> Option<Instant> {
        let messages = self.messages.lock().unwrap();
        messages.iter().copied().find(|&at| at >= from)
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
    fn chime(&self, sound: Sound, insist: bool, busy: bool) -> Result<Started, Declined> {
        let asked = Instant::now();
        let done = self.0.chime(sound, insist, busy);
        if done.is_ok() && matches!(sound, Sound::Finished(_)) {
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
        self.0.arm(revision, pass);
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
}

impl Alarm {
    pub(crate) fn new(origins: Vec<Origin>, limits: Limits) -> Self {
        let ear = Arc::new(Ear::default());
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let microphone = Arc::new(AtomicBool::new(false));
        let open = Arc::clone(&microphone);
        let player = Arc::new(Player::new(
            origins,
            limits,
            Box::new(Earpiece(Arc::clone(&ear))),
            Arc::clone(&output),
            Box::new(move || open.load(Ordering::SeqCst)),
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
            command: Box::new(move || command.load(Ordering::SeqCst)),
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
        }
    }

    fn heard_since(&self, from: Instant) -> Option<Instant> {
        let starts = self.ear.starts.lock().unwrap();
        starts.iter().copied().find(|&at| at >= from)
    }

    fn pass_heard_or_replaced(&self, index: usize, due: Instant, what: &str) -> bool {
        let least = ALARM_WAIT - Duration::from_millis(100);
        let (asked, accepted) = self.record.accepted(index);
        let after = accepted
            .checked_duration_since(due)
            .unwrap_or_else(|| panic!("{what}: accepted before its time"));
        assert!(
            after >= least && after <= PASS_LIMIT,
            "{what}: accepted {after:?} after due"
        );
        while self.heard_since(asked).is_none() && Instant::now() <= due + PASS_LIMIT {
            thread::sleep(Duration::from_millis(1));
        }
        if let Some(block) = self.heard_since(asked) {
            let waited = block.saturating_duration_since(due);
            eprintln!(
                "ALARM {what}: accepted {} ms and heard {} ms after due",
                after.as_millis(),
                waited.as_millis()
            );
            assert!(
                waited >= least && waited <= PASS_LIMIT,
                "{what}: accepted {after:?} and heard {waited:?} after due"
            );
            return true;
        }
        let message = self.record.message_since(asked).unwrap_or_else(|| {
            panic!("{what}: accepted {after:?} after due, not heard, no message or cue after it")
        });
        eprintln!(
            "ALARM {what}: accepted {} ms after due, silent, a message or cue {} ms after the acceptance",
            after.as_millis(),
            message.saturating_duration_since(accepted).as_millis()
        );
        false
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
        let waited = self
            .ear
            .melody(before)
            .checked_duration_since(from)
            .unwrap_or_else(|| panic!("{what}: a melody before its time"));
        eprintln!("ALARM {what}: {} ms after due", waited.as_millis());
        assert!(waited >= least && waited <= most, "{what}: {waited:?}");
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
        let mut heard = false;
        for (index, pass) in (usize::from(ringing)..).zip(0..2) {
            let due = due_pass(&alarm.timers, passed);
            let what = format!("a message every {every} ms, ringing {ringing}, pass {pass}");
            heard |= alarm.pass_heard_or_replaced(index, due, &what);
            passed = Some(due);
        }
        assert!(
            heard,
            "a message every {every} ms, ringing {ringing}: no melody was heard"
        );
    });
}

fn a_melody_lost_to_a_message_before_its_first_block_is_followed_by_the_next_in_time() {
    let source = hanging(false);
    let alarm = silent_alarm(&source);
    ring(&alarm.timers);
    alarm.ear.melody(0);
    alarm.command(true);
    alarm.ear.hold_next.store(true, Ordering::SeqCst);
    say(&alarm, source.addr);
    let (_, accepted) = alarm.record.accepted(1);
    while !alarm.ear.holding.load(Ordering::SeqCst) && accepted.elapsed() < Duration::from_secs(5) {
        pause(1);
    }
    let held = alarm.ear.holding.load(Ordering::SeqCst);
    say(&alarm, source.addr);
    alarm.ear.hold_next.store(false, Ordering::SeqCst);
    assert!(held, "the melody did not reach the output");
    let next = alarm.ear.melody(1).saturating_duration_since(accepted);
    let length = chime::length(Sound::Finished(1));
    eprintln!(
        "ALARM after a lost melody: the next {} ms after its acceptance",
        next.as_millis()
    );
    assert!(
        next >= length + BETWEEN_PASSES - Duration::from_millis(100),
        "the melody was not lost: {next:?}"
    );
    assert!(next <= length + BETWEEN_PASSES + PASS_LIMIT, "{next:?}");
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
    Hanging { addr, done }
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
    for (cued, addr) in [(true, source.addr), (false, failing.addr)] {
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
                let what = format!("row every {every} ms, cues {cued}");
                if !cued {
                    alarm.pass_between(0, rang, &what, Duration::ZERO, PASS_LIMIT);
                    return;
                }
                let mut passed = None;
                let mut heard = false;
                for index in 0..2 {
                    let due = due_pass(&alarm.timers, passed);
                    heard |= alarm.pass_heard_or_replaced(index, due, &what);
                    passed = Some(due);
                }
                assert!(heard, "{what}: no melody was heard");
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

#[test]
fn alarm_cases_that_wait_in_real_time() {
    let cases: [(&str, fn()); 26] = [
        (
            "a_melody_lost_to_a_message_before_its_first_block_is_followed_by_the_next_in_time",
            a_melody_lost_to_a_message_before_its_first_block_is_followed_by_the_next_in_time,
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
            "the_alarm_gets_a_third_worker_when_two_are_still_ending",
            the_alarm_gets_a_third_worker_when_two_are_still_ending,
        ),
    ];
    side_by_side(&cases);
}
