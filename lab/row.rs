
#[derive(Debug)]
enum Seen {
    Accepted(u64, Duration),
    Refused(String, crate::timers::Speech),
    Message,
    Sent,
}

type Record = Arc<Mutex<Vec<(Instant, Seen)>>>;

struct Recording(Arc<Player>, Record);

impl Chimer for Recording {
    fn chime(
        &self,
        sound: Sound,
        insist: bool,
        busy: bool,
    ) -> Result<crate::timers::Started, crate::timers::Declined> {
        let done = self.0.chime(sound, insist, busy);
        let seen = match &done {
            Ok(started) => Seen::Accepted(started.id, started.length),
            Err(declined) => Seen::Refused(declined.reason.clone(), declined.speech),
        };
        self.1.lock().unwrap().push((Instant::now(), seen));
        done
    }

    fn silence(&self, id: u64) {
        self.0.silence(id);
    }

    fn arm(&self, revision: u64, pass: Option<Pass>) {
        self.0.arm(revision, pass);
    }
}

fn lab_alarm(addr: SocketAddr) -> (Alarm, Record) {
    let record: Record = Arc::default();
    let ear = Arc::new(Ear::default());
    let output = Arc::new(Output::default());
    output.set_percent(100, "test");
    let microphone = Arc::new(AtomicBool::new(false));
    let open = Arc::clone(&microphone);
    let player = Arc::new(Player::new(
        vec![origin(addr)],
        patient(),
        Box::new(Earpiece(Arc::clone(&ear))),
        Arc::clone(&output),
        Box::new(move || open.load(Ordering::SeqCst)),
    ));
    let engaged = Arc::new(AtomicBool::new(false));
    let busy = Arc::clone(&engaged);
    let commanded = Arc::new(AtomicBool::new(false));
    let command = Arc::clone(&commanded);
    let timers = Timers::start(Parts {
        chimer: Some(Arc::new(Recording(Arc::clone(&player), Arc::clone(&record)))),
        busy: Box::new(move || busy.load(Ordering::SeqCst)),
        command: Box::new(move || command.load(Ordering::SeqCst)),
        store: None,
        limit: RING_LIMIT,
    })
    .unwrap();
    timers.gate(true);
    let alarm = Alarm {
        player,
        timers,
        ear,
        engaged,
        commanded,
        microphone,
        output,
    };
    (alarm, record)
}

fn lab_starts(ear: &Ear) -> Vec<Instant> {
    ear.starts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn lab_refused(turn: usize) -> usize {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = closed.local_addr().unwrap();
    drop(closed);
    let mut slow = 0;
    for every in [500, 1500] {
        let (alarm, record) = lab_alarm(addr);
        let over = AtomicBool::new(false);
        let mut rang = Instant::now();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            thread::scope(|scope| {
                let _stop = Stop(&over);
                scope.spawn(|| {
                    while !over.load(Ordering::SeqCst) {
                        record.lock().unwrap().push((Instant::now(), Seen::Message));
                        say(&alarm, addr);
                        record.lock().unwrap().push((Instant::now(), Seen::Sent));
                        pause(every);
                    }
                });
                pause(100);
                rang = Instant::now();
                ring(&alarm.timers);
                alarm.ear.melody(0);
            });
        }));
        let heard = lab_starts(&alarm.ear);
        let waited = heard.first().map(|at| at.saturating_duration_since(rang).as_secs_f64() * 1000.0);
        println!("LAB REFUSED turn {turn} every {every} first {waited:?}");
        if waited.is_none_or(|waited| waited > 1000.0) {
            slow += 1;
            let seen = record.lock().unwrap();
            for (at, seen) in seen.iter() {
                let at = if *at < rang {
                    -(rang.duration_since(*at).as_secs_f64() * 1000.0)
                } else {
                    at.duration_since(rang).as_secs_f64() * 1000.0
                };
                println!("LAB SLOW turn {turn} every {every} {at:9.1} {seen:?}");
            }
        }
    }
    slow
}

fn lab_once(turn: usize) -> [usize; 3] {
    let source = hanging(false);
    let (alarm, record) = lab_alarm(source.addr);
    let over = AtomicBool::new(false);
    let rang = Instant::now();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        thread::scope(|scope| {
            let _stop = Stop(&over);
            ring(&alarm.timers);
            let mut passed = Some(alarm.ear.melody(0));
            alarm.command(true);
            scope.spawn(|| {
                while !over.load(Ordering::SeqCst) {
                    record.lock().unwrap().push((Instant::now(), Seen::Message));
                    say(&alarm, source.addr);
                    record.lock().unwrap().push((Instant::now(), Seen::Sent));
                    thread::sleep(Duration::from_millis(500));
                }
            });
            thread::sleep(Duration::from_millis(100));
            for (before, pass) in (1usize..).zip(0..2) {
                let due = due_pass(&alarm.timers, passed);
                alarm.pass_after_due(before, due, &format!("lab pass {pass}"));
                passed = Some(due);
            }
        });
    }))
    .is_err();
    let ended = Instant::now();
    let heard = lab_starts(&alarm.ear);
    let seen = record.lock().unwrap();
    let ms = |at: Instant| at.saturating_duration_since(rang).as_secs_f64() * 1000.0;
    let accepted: Vec<_> = seen
        .iter()
        .filter_map(|(at, seen)| match seen {
            Seen::Accepted(id, length) => Some((*at, *id, *length)),
            _ => None,
        })
        .collect();
    let mut lost = 0;
    let mut odd = 0;
    for (index, &(at, id, _)) in accepted.iter().enumerate() {
        let next = accepted.get(index + 1).map_or(ended, |next| next.0);
        let block = heard.iter().find(|&&block| block >= at - Duration::from_millis(5) && block < next);
        let due = match index.checked_sub(1).map(|index| accepted[index]) {
            Some((previous, _, length)) => previous + length + Duration::from_millis(3500),
            None => rang,
        };
        let late = at.saturating_duration_since(due).as_secs_f64() * 1000.0;
        if late > 2500.0 {
            odd += 1;
            println!("LAB LATE turn {turn} id {id} accepted {late:.0} ms after the pass was due");
        }
        match block {
            Some(&block) => println!(
                "LAB ACC turn {turn} block {:.1} late {late:.0}",
                block.saturating_duration_since(at).as_secs_f64() * 1000.0
            ),
            None if ended.saturating_duration_since(at) > Duration::from_millis(500) => {
                lost += 1;
                let between: Vec<_> = seen
                    .iter()
                    .filter(|(when, seen)| {
                        matches!(seen, Seen::Sent)
                            && *when >= at
                            && *when <= at + Duration::from_millis(400)
                    })
                    .map(|(when, _)| format!("{:.1}", ms(*when) - ms(at)))
                    .collect();
                if between.is_empty() {
                    odd += 1;
                }
                println!("LAB LOST turn {turn} id {id} late {late:.0} messages after acceptance {between:?} ms");
            }
            None => {}
        }
    }
    let mut long = false;
    for pair in heard.windows(2) {
        let gap = (pair[1] - pair[0]).as_secs_f64();
        println!("LAB GAP turn {turn} {gap:.2}");
        long |= gap > 10.0;
    }
    if failed || long || odd > 0 {
        let mut all: Vec<(f64, String)> = seen
            .iter()
            .filter(|(_, seen)| !matches!(seen, Seen::Sent))
            .map(|(at, seen)| (ms(*at), format!("{seen:?}")))
            .chain(heard.iter().map(|&at| (ms(at), "FIRST BLOCK".to_string())))
            .collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (at, line) in all {
            println!("LAB REC turn {turn} {at:9.1} {line}");
        }
    }
    println!("LAB TURN {turn} failed {failed} lost {lost} other {odd}");
    [usize::from(failed), lost, odd]
}
