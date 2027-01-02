use super::*;
use crate::{
    announce::{ALARM_FIRST, Device, MAX_WORKERS, STOPPING, SoftwareSink, Task},
    chime,
    http_source::Limits,
    timers::{Heard, Pass},
};

const MESSAGE: usize = 1_920;
const LONG: i16 = 10_000;
const BUSY: &str = "busy with earlier announcements";
const ENDS: [fn(&Player, u64); 3] = [
    |player, _| player.stop(),
    |player, _| player.interrupt(),
    |player, id| player.hush(id),
];

struct Stuck {
    stage: Stage,
    stuck: Arc<AtomicBool>,
}

impl Sink for Stuck {
    fn begin(&mut self, format: Format) {
        self.stage.begin(format);
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        self.stage.write(pcm, cancel)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        self.stage.drain(cancel)
    }

    fn discard(&mut self) {
        self.stage.discard();
        let started = Instant::now();
        while self.stuck.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

struct Burst {
    rig: Rig,
    shop: Shop,
    stuck: Arc<AtomicBool>,
}

fn level(number: usize) -> i16 {
    1_000 + number as i16
}

fn name(number: usize) -> String {
    format!("{number}.wav")
}

fn answers(path: &str, mut stream: TcpStream) {
    let name = path.trim_start_matches("/announce/");
    match name.trim_end_matches(".wav").parse() {
        Ok(number) => file(&mut stream, &[level(number); MESSAGE]),
        Err(_) if name == "silent.wav" => {
            let _ = stream.read(&mut [0]);
        }
        Err(_) => endless(stream),
    }
}

type Served = Arc<Mutex<Vec<(Instant, Instant, String, bool)>>>;

fn answers_noted(served: &Served, path: &str, mut stream: TcpStream) {
    let begun = Instant::now();
    let whole = if path.ends_with("/7.wav") {
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").is_ok()
            && stream.write_all(&header(48_000, 1, None)).is_ok()
            && stream.write_all(&bytes(&[level(7); MESSAGE])).is_ok()
    } else {
        answers(path, stream);
        false
    };
    let name = path.trim_start_matches("/announce/").to_string();
    let mut served = served.lock().unwrap();
    served.push((begun, Instant::now(), name, whole));
}

fn settled_at() -> (Arc<Ticket>, thread::JoinHandle<Option<Instant>>) {
    let (mut wake, waker) = std::os::unix::net::UnixStream::pair().unwrap();
    let told = thread::spawn(move || wake.read(&mut [0]).ok().map(|_| Instant::now()));
    (Ticket::new(Arc::new(waker)), told)
}

fn sums_up(samples: &[i16]) -> String {
    let mut runs: Vec<(i16, usize)> = Vec::new();
    for &sample in samples {
        match runs.last_mut() {
            Some((level, count)) if *level == sample => *count += 1,
            _ => runs.push((sample, 1)),
        }
    }
    let (first, last) = (runs.first(), runs.last());
    format!(
        "{} samples, {} runs, first {first:?}, last {last:?}",
        samples.len(),
        runs.len()
    )
}

impl Burst {
    fn new() -> Self {
        Self::serving(answers)
    }

    fn serving(respond: impl Fn(&str, TcpStream) + Send + Sync + 'static) -> Self {
        let shop = Shop::new(respond);
        let stuck = Arc::new(AtomicBool::new(false));
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let booth = Arc::new(Booth::default());
        let engaged = Arc::new(AtomicBool::new(false));
        let (input, asks) = (Arc::clone(&engaged), Arc::clone(&engaged));
        let sink: Device = Box::new(Stuck {
            stage: Stage {
                booth: Arc::clone(&booth),
                clock: SoftwareSink::new(Duration::from_millis(10)),
            },
            stuck: Arc::clone(&stuck),
        });
        let limits = Limits {
            connect: Duration::from_secs(10),
            response: Duration::from_secs(10),
            stall: Duration::from_secs(10),
            ..quick()
        };
        let player = Player::new(
            vec![origin(shop.addr)],
            limits,
            sink,
            Arc::clone(&output),
            Box::new(move || input.load(Ordering::SeqCst)),
        )
        .with_desk(Desk {
            origins: Vec::new(),
            limits,
            pace: short_pace(),
            engaged: Box::new(move || asks.load(Ordering::SeqCst)),
        });
        let rig = Rig {
            player: Arc::new(player),
            output,
            engaged,
            booth,
        };
        Self { rig, shop, stuck }
    }

    fn held() -> (Self, Arc<Ticket>) {
        let burst = Self::new();
        burst.stuck.store(true, Ordering::SeqCst);
        let first = burst.speak("long.wav").1;
        burst
            .rig
            .wait("the first sound", |_| burst.heard() == [LONG]);
        (burst, first)
    }

    fn speak(&self, name: &str) -> (u64, Arc<Ticket>) {
        self.speak_for(name, ticket())
    }

    fn speak_for(&self, name: &str, ticket: Arc<Ticket>) -> (u64, Arc<Ticket>) {
        let url = self.shop.url(name);
        let id = self
            .rig
            .player
            .speak(&[&url], Order::now(), ticket.completion())
            .unwrap();
        (id, ticket)
    }

    fn announce(&self, name: &str) -> Result<(), String> {
        self.rig.player.announce(&self.shop.url(name), Order::now())
    }

    fn free(&self) {
        self.stuck.store(false, Ordering::SeqCst);
    }

    fn quiet(&self) {
        let started = Instant::now();
        while !self.rig.player.quiet() {
            assert!(started.elapsed() < Duration::from_secs(20), "not quiet");
            thread::sleep(Duration::from_millis(1));
        }
        let state = self.rig.player.shared.lock();
        assert!(state.next.is_none() && state.current.is_none());
    }

    fn workers(&self) -> usize {
        self.rig.player.shared.workers.load(Ordering::SeqCst)
    }

    fn threads(&self) -> usize {
        self.rig.player.shared.handles().len()
    }

    fn heard(&self) -> Vec<i16> {
        let takes = self.rig.booth.takes();
        let firsts = takes.iter().filter_map(|take| take.samples.first());
        firsts.copied().filter(|&level| level >= 1_000).collect()
    }

    fn whole(&self, number: usize) -> bool {
        let takes = self.rig.booth.takes();
        takes
            .last()
            .is_some_and(|take| take.samples == [level(number); MESSAGE])
    }

    fn plays_next(&self, number: usize) {
        self.announce(&name(number)).unwrap();
        self.quiet();
        assert!(self.whole(number));
        assert_eq!(self.rig.activity(), Activity::Idle);
    }
}

#[test]
fn the_newest_of_a_burst_plays_and_the_ones_between_are_never_asked_for() {
    for count in [1, 2, 3, 5, 50] {
        for cued in [false, true] {
            let (burst, first) = Burst::held();
            let tickets: Vec<_> = (1..=count)
                .map(|number| {
                    let ticket = if cued {
                        burst.announce(&name(number)).unwrap();
                        None
                    } else {
                        Some(burst.speak(&name(number)).1)
                    };
                    assert_eq!((burst.workers(), burst.threads()), (2, 2));
                    assert_eq!(burst.rig.activity(), Activity::Playing);
                    assert!(burst.rig.player.playing() && !burst.rig.player.quiet());
                    ticket
                })
                .collect();
            burst.free();
            burst.quiet();
            assert_eq!(burst.heard(), [LONG, level(count)]);
            assert!(burst.whole(count));
            assert_eq!(burst.shop.paths(), ["long.wav".into(), name(count)]);
            assert_eq!(first.played(), Some(false));
            for (ticket, number) in tickets.iter().flatten().zip(1..) {
                assert_eq!(ticket.played(), Some(number == count), "{number}/{count}");
            }
            assert_eq!(burst.rig.activity(), Activity::Idle);
            assert!(!burst.rig.player.playing());
        }
    }
}

#[test]
fn the_newest_plays_when_the_orders_come_some_milliseconds_apart() {
    for older in ["silent.wav", "long.wav"] {
        for gap in [0, 1, 5, 20, 60] {
            let served = Served::default();
            let noted = Arc::clone(&served);
            let burst = Burst::serving(move |path, stream| answers_noted(&noted, path, stream));
            let started = Instant::now();
            let mut orders = Vec::new();
            let tickets: Vec<_> = (0..12)
                .map(|number| {
                    if number > 0 {
                        thread::sleep(Duration::from_millis(gap));
                    }
                    let given = Instant::now();
                    let (id, ticket) = if number % 2 == 0 {
                        burst.speak(older)
                    } else {
                        burst.announce(older).unwrap();
                        orders.push((given, Instant::now(), None));
                        return None;
                    };
                    orders.push((given, Instant::now(), Some(id)));
                    assert!(burst.workers() <= MAX_WORKERS);
                    Some(ticket)
                })
                .collect();
            let (own, told) = settled_at();
            let given = Instant::now();
            let (id, newest) = burst.speak_for("7.wav", own);
            orders.push((given, Instant::now(), Some(id)));
            burst.quiet();
            let quiet = Instant::now();
            let told = told.join().unwrap();
            if !burst.whole(7)
                || newest.played() != Some(true)
                || burst.shop.paths().last().is_none_or(|path| path != "7.wav")
                || std::env::var_os("BURST_REPORT").is_some()
            {
                let takes = burst.rig.booth.takes();
                let at = |time: Instant| {
                    let time = time.saturating_duration_since(started);
                    format!("{:.3}", time.as_secs_f64() * 1000.0)
                };
                eprintln!("BURST older {older}, every {gap} ms, newest {id}, times in ms");
                for (number, (from, to, id)) in orders.iter().enumerate() {
                    eprintln!("BURST order {number}: {} to {}, {id:?}", at(*from), at(*to));
                }
                for (number, take) in takes.iter().enumerate() {
                    eprintln!(
                        "BURST take {number}: begun {}, last {}, drained {}, discarded {}, {} Hz {} ch, {}",
                        at(take.begun),
                        at(take.last),
                        take.drained,
                        take.discarded,
                        take.format.rate,
                        take.format.channels,
                        sums_up(&take.samples)
                    );
                }
                for (number, ticket) in tickets.iter().enumerate() {
                    let played = ticket.as_ref().map(|ticket| ticket.played());
                    eprintln!("BURST told {number}: {played:?}");
                }
                eprintln!(
                    "BURST told newest: {:?} at {:?}, quiet at {}",
                    newest.played(),
                    told.map(at),
                    at(quiet)
                );
                eprintln!("BURST asked: {:?}", burst.shop.paths());
                for (from, to, name, whole) in served.lock().unwrap().iter() {
                    eprintln!(
                        "BURST served {name}: {} to {}, whole {whole}",
                        at(*from),
                        at(*to)
                    );
                }
                let state = burst.rig.player.shared.lock();
                eprintln!("BURST last report: {} {:?}", state.reported, state.last);
            }
            assert!(burst.whole(7), "{older}, every {gap} ms");
            assert_eq!(newest.played(), Some(true));
            assert_eq!(burst.shop.paths().last().unwrap(), "7.wav");
            for ticket in tickets.iter().flatten() {
                assert_eq!(ticket.played(), Some(false));
            }
            assert_eq!(burst.rig.activity(), Activity::Idle);
        }
    }
}

#[test]
fn a_replaced_order_has_left_before_the_newest_sounds() {
    for _ in 0..10 {
        let (burst, first) = Burst::held();
        let (_, waiting) = burst.speak("1.wav");
        let (id, newest) = burst.speak("long.wav");
        burst.free();
        burst.rig.wait("the newest", |_| burst.heard().len() == 2);
        assert_eq!(first.played(), Some(false));
        assert_eq!(waiting.played(), Some(false));
        assert_eq!(newest.played(), None);
        assert_eq!(burst.workers(), 1);
        burst.rig.player.hush(id);
        burst.quiet();
        assert_eq!(newest.played(), Some(false));
    }
}

#[test]
fn a_stop_drops_the_newest_in_every_phase_and_it_is_told_after_the_output() {
    for end in ENDS {
        let burst = Burst::new();
        let (id, unanswered) = burst.speak("silent.wav");
        burst
            .rig
            .wait("the request", |_| !burst.shop.paths().is_empty());
        end(&burst.rig.player, id);
        burst.quiet();
        assert_eq!(unanswered.played(), Some(false));
        assert!(burst.heard().is_empty());
        burst.plays_next(9);
        for count in [1, 2, 4] {
            let (burst, first) = Burst::held();
            let orders: Vec<_> = (1..=count)
                .map(|number| burst.speak(&name(number)))
                .collect();
            let (id, newest) = orders.last().unwrap();
            end(&burst.rig.player, *id);
            assert!(!burst.rig.player.playing() && !burst.rig.player.quiet());
            assert_eq!(burst.rig.activity(), Activity::Idle);
            assert_eq!(newest.played(), None);
            burst.free();
            burst.quiet();
            assert_eq!(first.played(), Some(false));
            for (_, ticket) in &orders {
                assert_eq!(ticket.played(), Some(false));
            }
            assert_eq!(burst.heard(), [LONG]);
            assert_eq!(burst.shop.paths(), ["long.wav"]);
            burst.plays_next(9);
        }
    }
}

#[test]
fn a_stop_for_an_older_order_leaves_the_newest_alone() {
    let (burst, _) = Burst::held();
    let (older, _) = burst.speak("1.wav");
    burst.speak("2.wav");
    let (_, newest) = burst.speak("3.wav");
    burst.rig.player.hush(older);
    burst.free();
    burst.quiet();
    assert!(burst.whole(3));
    assert_eq!(newest.played(), Some(true));
}

#[test]
fn closing_drops_the_newest() {
    let (burst, _) = Burst::held();
    burst.speak("1.wav");
    let (_, newest) = burst.speak("2.wav");
    burst.rig.player.close();
    assert_eq!(burst.announce("3.wav"), Err(STOPPING.into()));
    burst.free();
    assert!(
        burst
            .rig
            .player
            .wait_closed(Instant::now() + Duration::from_secs(20))
    );
    assert_eq!(newest.played(), Some(false));
    assert_eq!(burst.threads(), 0);
    assert_eq!(burst.shop.paths(), ["long.wav"]);
}

#[test]
fn an_opening_voice_input_drops_the_newest() {
    let (burst, _) = Burst::held();
    burst.speak("1.wav");
    let (_, newest) = burst.speak("2.wav");
    burst.rig.engaged.store(true, Ordering::SeqCst);
    assert_eq!(
        burst.announce("3.wav"),
        Err("the voice input is open".into())
    );
    assert!(!burst.rig.player.playing() && !burst.rig.player.quiet());
    burst.free();
    burst.quiet();
    assert_eq!(newest.played(), Some(false));
    assert_eq!(burst.heard(), [LONG]);
    assert_eq!(burst.shop.paths(), ["long.wav"]);
}

#[test]
fn an_alarm_goes_before_the_newest_and_no_message_takes_its_place() {
    for late in [false, true] {
        let (burst, _) = Burst::held();
        let player = &burst.rig.player;
        let (sender, told) = mpsc::channel();
        player.listen(Box::new(move |id, heard| {
            let _ = sender.send((id, heard));
        }));
        burst.speak("1.wav");
        let (_, newest) = burst.speak("2.wav");
        let sound = Sound::Finished(0);
        let refused = player.chime(sound, false, false).unwrap_err();
        assert_eq!(refused.reason, "the output is in use");
        assert_eq!(newest.played(), None);
        if late {
            let due = Instant::now() - Duration::from_secs(40);
            player.arm(1, Some(Pass { due, held: due }));
        }
        let alarm = player.chime(sound, !late, false).unwrap();
        assert_eq!(burst.workers(), MAX_WORKERS + 1);
        assert_eq!(newest.played(), Some(false));
        assert_eq!(burst.announce("3.wav"), Err(ALARM_FIRST.into()));
        assert_eq!(burst.threads(), MAX_WORKERS + 1);
        burst.free();
        burst.quiet();
        let takes = burst.rig.booth.takes();
        assert!(takes.last().unwrap().samples == chime::samples(sound));
        assert_eq!(takes.len(), 2);
        assert_eq!(burst.shop.paths(), ["long.wav"]);
        assert_eq!(
            told.try_iter().collect::<Vec<_>>(),
            [(alarm.id, Heard::Begun)]
        );
        burst.plays_next(9);
    }
}

#[test]
fn a_due_alarm_with_no_speech_before_it_keeps_its_place_while_both_workers_end() {
    for end in ENDS {
        let (burst, _) = Burst::held();
        let player = &burst.rig.player;
        let (sender, told) = mpsc::channel();
        player.listen(Box::new(move |id, heard| {
            let _ = sender.send((id, heard));
        }));
        let (id, _) = burst.speak("1.wav");
        end(player, id);
        let due = Instant::now();
        player.arm(1, Some(Pass { due, held: due }));
        assert_eq!(burst.announce("2.wav"), Err(ALARM_FIRST.into()));
        let sound = Sound::Finished(0);
        let alarm = player.chime(sound, false, false).unwrap();
        let refused = ticket();
        let url = burst.shop.url("3.wav");
        assert_eq!(
            player.speak(&[&url], Order::now(), refused.completion()),
            Err(ALARM_FIRST.into())
        );
        assert_eq!(refused.played(), Some(false));
        assert_eq!(burst.workers(), MAX_WORKERS + 1);
        burst.free();
        burst.quiet();
        let takes = burst.rig.booth.takes();
        assert!(takes.last().unwrap().samples == chime::samples(sound));
        assert_eq!(takes.len(), 2);
        assert_eq!(burst.shop.paths(), ["long.wav"]);
        assert_eq!(
            told.try_iter().collect::<Vec<_>>(),
            [(alarm.id, Heard::Begun)]
        );
        burst.plays_next(9);
    }
}

#[test]
fn the_newest_still_plays_when_no_due_alarm_would_start_at_once() {
    let minute = Duration::from_secs(60);
    for name in ["speech first", "due later", "dismissed", "a free worker"] {
        let (burst, _) = Burst::held();
        let player = &burst.rig.player;
        if name != "a free worker" {
            burst.speak("1.wav");
        }
        if name != "speech first" {
            player.stop();
        }
        let now = Instant::now();
        let due = if name == "due later" {
            now + minute
        } else {
            now
        };
        let held = now + minute;
        player.arm(1, Some(Pass { due, held }));
        if name == "dismissed" {
            player.arm(2, None);
        }
        let (_, newest) = burst.speak("2.wav");
        assert_eq!(burst.workers(), MAX_WORKERS);
        burst.free();
        burst.quiet();
        assert!(burst.whole(2), "{name}");
        assert_eq!(newest.played(), Some(true), "{name}");
    }
}

#[test]
fn the_newest_follows_an_alarm_that_has_begun_while_all_workers_are_taken() {
    let burst = Burst::new();
    let player = &burst.rig.player;
    let (sender, told) = mpsc::channel();
    player.listen(Box::new(move |_, heard| {
        let _ = sender.send(heard);
    }));
    let held: Vec<_> = (0..MAX_WORKERS)
        .map(|_| player.worker(MAX_WORKERS).unwrap())
        .collect();
    let refused = player.chime(Sound::Started, false, false).unwrap_err();
    assert_eq!(refused.reason, BUSY);
    let due = Instant::now();
    player.arm(1, Some(Pass { due, held: due }));
    player.chime(Sound::Finished(0), false, false).unwrap();
    assert_eq!(told.recv_timeout(Duration::from_secs(20)), Ok(Heard::Begun));
    burst.stuck.store(true, Ordering::SeqCst);
    burst.speak("1.wav");
    let (_, newest) = burst.speak("2.wav");
    assert_eq!(burst.workers(), MAX_WORKERS + 1);
    assert_eq!(burst.threads(), 1);
    drop(held);
    burst.free();
    burst.quiet();
    assert!(burst.whole(2));
    assert_eq!(newest.played(), Some(true));
    assert_eq!(burst.shop.paths(), ["2.wav"]);
}

#[test]
fn an_order_without_a_worker_left_ends_as_not_played() {
    let burst = Burst::new();
    let player = &burst.rig.player;
    let held: Vec<_> = (0..MAX_WORKERS)
        .map(|_| player.worker(MAX_WORKERS).unwrap())
        .collect();
    let (_, newest) = burst.speak("1.wav");
    assert!(player.playing());
    drop(held);
    assert_eq!(newest.played(), Some(false));
    assert!(player.quiet() && !player.playing());
    burst.plays_next(9);
    assert_eq!(burst.shop.paths(), ["9.wav"]);
}

#[test]
fn an_order_whose_thread_cannot_start_leaves_the_waiting_one_to_the_last_worker() {
    for alone in [false, true] {
        let burst = if alone { Burst::new() } else { Burst::held().0 };
        let player = &burst.rig.player;
        let held = alone.then(|| player.worker(MAX_WORKERS).unwrap());
        let failed = ticket();
        let (_, ready) = player
            .take_over(|job| {
                let task = Task {
                    sound: None,
                    cue: false,
                    targets: vec![player.admit(&burst.shop.url("1.wav")).unwrap()],
                    limits: player.limits(),
                    order: Order::now(),
                    job,
                };
                (task, Some(failed.completion()))
            })
            .unwrap();
        let (worker, work) = ready.unwrap();
        let (_, newest) = burst.speak("2.wav");
        assert_eq!(burst.workers(), MAX_WORKERS);
        drop(held);
        player.shared.starved.store(true, Ordering::SeqCst);
        assert_eq!(
            player.spawn(worker, work),
            Err("cannot start a thread".into())
        );
        player.shared.starved.store(false, Ordering::SeqCst);
        assert_eq!(failed.played(), Some(false));
        if alone {
            assert!(player.quiet() && !player.playing());
            assert_eq!(burst.rig.activity(), Activity::Idle);
            assert_eq!(newest.played(), Some(false));
        } else {
            assert!(player.playing());
            assert_eq!(newest.played(), None);
            burst.free();
            burst.quiet();
            assert!(burst.whole(2));
            assert_eq!(newest.played(), Some(true));
        }
        burst.plays_next(9);
        assert!(!burst.shop.paths().contains(&"1.wav".into()));
    }
}

#[test]
fn only_an_order_that_nobody_stopped_counts_as_dropped() {
    let (burst, _) = Burst::held();
    let dropped = || burst.rig.player.shared.lock().drop_next();
    burst.speak("1.wav");
    let (_, newest) = burst.speak("2.wav");
    assert!(dropped());
    assert!(!dropped());
    assert_eq!(newest.played(), Some(false));
    for end in ENDS {
        let (id, newest) = burst.speak("3.wav");
        end(&burst.rig.player, id);
        assert_eq!(newest.played(), None);
        assert!(!dropped());
        assert_eq!(newest.played(), Some(false));
    }
    burst.free();
    burst.quiet();
}

#[test]
fn a_panic_in_the_output_leaves_no_order_behind() {
    for alone in [false, true] {
        let burst = Burst::new();
        burst.stuck.store(true, Ordering::SeqCst);
        burst.speak("long.wav");
        burst.rig.wait("sound", |_| burst.heard() == [LONG]);
        burst.rig.booth.panics.store(true, Ordering::SeqCst);
        burst.rig.wait("the panic", |rig| {
            rig.booth.takes().last().unwrap().discarded
        });
        let held = alone.then(|| burst.rig.player.worker(MAX_WORKERS).unwrap());
        burst.speak("1.wav");
        let (_, newest) = burst.speak("2.wav");
        drop(held);
        burst.free();
        burst.quiet();
        assert!(!burst.rig.player.healthy());
        assert_eq!(newest.played(), Some(false));
        assert_eq!(burst.rig.activity(), Activity::Idle);
        assert_eq!(burst.shop.paths(), ["long.wav"]);
    }
}

#[test]
fn media_comes_back_after_a_burst() {
    let burst = Burst::new();
    burst.rig.play(&burst.shop.url("long.wav"));
    burst.rig.wait("media", |_| burst.heard() == [LONG]);
    for number in 1..=5 {
        burst.announce(&name(number)).unwrap();
        assert_eq!(burst.rig.activity(), Activity::Playing);
    }
    burst.rig.wait("media after the newest", |rig| {
        let takes = rig.booth.takes();
        let newest = takes
            .iter()
            .position(|take| take.samples == [level(5); MESSAGE]);
        newest.is_some_and(|newest| {
            newest + 1 < takes.len() && takes.last().unwrap().samples.last() == Some(&LONG)
        })
    });
    let paths = burst.shop.paths();
    assert_eq!(paths.iter().filter(|path| *path == "long.wav").count(), 1);
    burst.rig.player.stop();
    burst.rig.idle();
}

#[test]
fn orders_stops_and_alarms_from_many_threads_leave_nothing_behind() {
    let burst = Burst::new();
    for round in 0..5 {
        let over = AtomicBool::new(false);
        let tickets = Mutex::new(Vec::new());
        thread::scope(|scope| {
            let orders: Vec<_> = (0..4)
                .map(|caller| {
                    let (burst, tickets) = (&burst, &tickets);
                    scope.spawn(move || {
                        for number in 0..25 {
                            if caller % 2 == 0 {
                                let _ = burst.announce(&name(number));
                            } else {
                                let ticket = ticket();
                                let url = burst.shop.url("silent.wav");
                                let player = &burst.rig.player;
                                let _ = player.speak(&[&url], Order::now(), ticket.completion());
                                tickets.lock().unwrap().push(ticket);
                            }
                            assert!(burst.workers() <= MAX_WORKERS + 1);
                            thread::yield_now();
                        }
                    })
                })
                .collect();
            scope.spawn(|| {
                while !over.load(Ordering::SeqCst) {
                    let _ = burst.rig.player.chime(Sound::Finished(0), true, false);
                    thread::sleep(Duration::from_micros(700));
                    burst.rig.player.stop();
                    thread::sleep(Duration::from_micros(300));
                    burst.rig.player.interrupt();
                }
            });
            for thread in orders {
                thread.join().unwrap();
            }
            over.store(true, Ordering::SeqCst);
        });
        let newest = 100 + round;
        burst
            .rig
            .wait("the alarm", |_| burst.announce(&name(newest)).is_ok());
        burst.quiet();
        assert!(burst.whole(newest), "round {round}");
        assert_eq!(burst.rig.activity(), Activity::Idle);
        for ticket in tickets.into_inner().unwrap() {
            assert_eq!(ticket.played(), Some(false));
        }
    }
}
