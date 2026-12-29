use super::{actions, *};
use crate::{
    proto::{Fields, Message, Value},
    timer_state::MAX_WAITING,
    timer_state::tests::{Directory, READ_TAKES},
    timers::{Answer, Dismissal, Sound, Stale, Timers, tests as timers_tests},
};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    sync::{Arc, mpsc},
};

const WALL: i64 = 1_800_000_000;

fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn set(id: &str, due: i64, now: i64) -> Call {
    Call::Set {
        id: id.into(),
        due,
        now,
        name: "wake up".into(),
    }
}

fn clear(id: &str, now: i64) -> Call {
    Call::Clear { id: id.into(), now }
}

fn time(now: i64) -> Call {
    Call::Time { now }
}

fn armed(book: &Book) -> BTreeMap<String, i64> {
    book.records
        .iter()
        .filter_map(|r| r.armed.map(|a| (r.id.clone(), a.due)))
        .collect()
}

fn ringing(book: &Book) -> Vec<(String, i64)> {
    let mut list: Vec<_> = book.ringing.iter().map(|r| (r.id.clone(), r.due)).collect();
    list.sort();
    list
}

fn stamp(clock_ms: u64) -> Stamp {
    Stamp {
        boot: "0a1b".into(),
        clock_ms,
        wall_ms: None,
    }
}

fn restart(book: &Book, at: Instant, away: Duration) -> Book {
    let text = book.encode(&stamp(0), at);
    let (_, saved) = decode(text.as_bytes()).unwrap();
    Book::restore(LIMIT, saved, away, at + away).0
}

#[test]
fn a_sync_at_the_due_time_rings_and_arms_the_next_day() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    let due = WALL + 100;
    book.apply(&set("a", due, WALL), start).unwrap();
    let ticked = book
        .apply(&set("a", due + 86_400, due), start + secs(99))
        .unwrap();
    assert_eq!(ticked.rang, 1);
    assert_eq!(ringing(&book), [("a".to_string(), due)]);
    assert_eq!(armed(&book)["a"], due + 86_400);
}

#[test]
fn a_move_just_before_the_time_rings_at_the_new_time_only() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    book.apply(&set("a", WALL + 100, WALL), start).unwrap();
    book.apply(&set("a", WALL + 3700, WALL + 95), start + secs(95))
        .unwrap();
    assert_eq!(book.tick(start + secs(3000)), Ticked::default());
    assert_eq!(book.tick(start + secs(3700)).rang, 1);
    assert_eq!(ringing(&book), [("a".to_string(), WALL + 3700)]);
}

#[test]
fn a_served_occurrence_stays_served_and_a_new_one_rings() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    let due = WALL + 10;
    book.apply(&set("a", due, WALL), start).unwrap();
    assert_eq!(book.tick(start + secs(10)).rang, 1);
    assert_eq!(book.dismiss(None), 1);
    let mut book = restart(&book, start + secs(11), secs(1));
    book.apply(&set("a", due, WALL + 5), start + secs(12))
        .unwrap();
    assert!(armed(&book).is_empty() && ringing(&book).is_empty());
    book.apply(&set("a", due + 30, due), start + secs(13))
        .unwrap();
    assert_eq!(armed(&book)["a"], due + 30);
    book.apply(&clear("a", WALL + 12), start + secs(14))
        .unwrap();
    assert!(armed(&book).is_empty());
    book.apply(&set("a", due + 30, WALL + 13), start + secs(15))
        .unwrap();
    assert_eq!(armed(&book)["a"], due + 30);
}

#[test]
fn a_clear_does_not_silence_what_rings() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    book.apply(&set("a", WALL + 10, WALL), start).unwrap();
    book.tick(start + secs(10));
    book.apply(&clear("a", WALL + 11), start + secs(11))
        .unwrap();
    assert!(book.is_ringing());
    assert_eq!(book.tick(start + secs(10) + LIMIT).expired, 1);
    assert!(!book.is_ringing());
}

#[test]
fn what_came_more_than_ten_minutes_ago_is_dropped() {
    let start = Instant::now();
    for (late, rang, dropped) in [(599, 1, 0), (600, 0, 1)] {
        let mut book = Book::new(LIMIT);
        book.apply(&set("a", WALL + 100, WALL), start).unwrap();
        let ticked = book.apply(&time(WALL + 100 + late), start).unwrap();
        assert_eq!((ticked.rang, ticked.dropped), (rang, dropped));
        assert!(armed(&book).is_empty());
        book.apply(&set("a", WALL + 100, WALL), start).unwrap();
        assert!(armed(&book).is_empty());
    }
}

#[test]
fn a_refused_call_changes_nothing() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    for index in 0..MAX_ALARMS {
        book.apply(&set(&format!("{index}"), WALL + 100, WALL), start)
            .unwrap();
    }
    let before = (armed(&book), book.revision());
    let long = "a".repeat(65);
    for (call, reason) in [
        (set("", WALL + 10, WALL), "alarm_id is not valid"),
        (set(&long, WALL + 10, WALL), "alarm_id is not valid"),
        (set("a\n", WALL + 10, WALL), "alarm_id is not valid"),
        (clear("", WALL), "alarm_id is not valid"),
        (
            set("0", WALL + 200, WALL + 200),
            "due is not within the next seven days",
        ),
        (
            set("0", WALL + 200 + HORIZON + 1, WALL + 200),
            "due is not within the next seven days",
        ),
        (
            set("0", WALL, EARLIEST - 1),
            "now is not a time this device accepts",
        ),
        (time(-1), "now is not a time this device accepts"),
        (set("more", WALL + 100, WALL), "too many alarms"),
    ] {
        assert_eq!(book.apply(&call, start).unwrap_err(), reason, "{call:?}");
        assert_eq!((armed(&book), book.revision()), before);
    }
    book.apply(&set("0", WALL + 500, WALL), start).unwrap();
    assert_eq!(armed(&book)["0"], WALL + 500);
}

#[test]
fn a_repeated_sync_does_not_count_as_a_change() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    book.apply(&set("a", WALL + 1000, WALL), start).unwrap();
    let revision = book.revision();
    for minute in 1..10 {
        let after = secs(minute * 60) + Duration::from_millis(minute * 90);
        let wall = WALL + i64::try_from(minute * 60).unwrap();
        book.apply(&set("a", WALL + 1000, wall), start + after)
            .unwrap();
    }
    assert_eq!(book.revision(), revision);
    book.apply(&time(WALL + 700), start + secs(600)).unwrap();
    assert!(book.revision() > revision);
}

struct Random(u64);

impl Random {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % below
    }
}

#[derive(Default)]
struct Model {
    armed: BTreeMap<String, (i64, u64)>,
    served: BTreeMap<String, VecDeque<i64>>,
    ringing: Vec<(String, i64, u64)>,
}

impl Model {
    fn come(&mut self, id: &str, t: u64, late: u64) {
        let Some((due, _)) = self.armed.remove(id) else {
            return;
        };
        let served = self.served.entry(id.into()).or_default();
        assert!(!served.contains(&due), "{id} came twice at {due}");
        served.push_back(due);
        if served.len() > SERVED {
            served.pop_front();
        }
        if late < LIMIT.as_secs() {
            self.ringing.push((id.into(), due, t + LIMIT.as_secs()));
        }
    }

    fn tick(&mut self, t: u64) {
        let due: Vec<String> = self
            .armed
            .iter()
            .filter(|(_, (_, at))| *at <= t)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.come(&id, t, 0);
        }
        self.ringing.retain(|(_, _, until)| *until > t);
    }

    fn apply(&mut self, call: &Call, t: u64) {
        let wall = call.now();
        let ids: Vec<String> = self.armed.keys().cloned().collect();
        for id in ids {
            let due = self.armed[&id].0;
            if due <= wall {
                self.come(&id, t, (wall - due).unsigned_abs());
            } else {
                self.armed
                    .insert(id, (due, t + (due - wall).unsigned_abs()));
            }
        }
        match call {
            Call::Set { id, due, .. } => {
                let rings = self.ringing.iter().any(|r| r.0 == *id && r.1 == *due);
                let served = self.served.get(id).is_some_and(|s| s.contains(due));
                if !rings && !served {
                    let at = t + (due - wall).unsigned_abs();
                    self.armed.insert(id.clone(), (*due, at));
                }
            }
            Call::Clear { id, .. } => {
                self.armed.remove(id);
            }
            Call::Time { .. } => {}
        }
    }

    fn check(&self, book: &Book, seed: u64, step: u64) {
        let dues: BTreeMap<String, i64> = self
            .armed
            .iter()
            .map(|(id, (due, _))| (id.clone(), *due))
            .collect();
        let mut rings: Vec<(String, i64)> = self
            .ringing
            .iter()
            .map(|(id, due, _)| (id.clone(), *due))
            .collect();
        rings.sort();
        assert_eq!(armed(book), dues, "seed {seed} step {step}");
        assert_eq!(ringing(book), rings, "seed {seed} step {step}");
    }
}

#[test]
fn random_calls_restarts_and_clocks_agree_with_a_simple_model() {
    for seed in 0..300 {
        let mut random = Random(seed);
        let origin = Instant::now();
        let mut book = Book::new(LIMIT);
        let mut model = Model::default();
        let mut t = 0u64;
        let mut skew = 0i64;
        for step in 0..300 {
            let id = format!("{}", random.next(3));
            let now = WALL + i64::try_from(t).unwrap() + skew;
            match random.next(8) {
                0 => {
                    let span = [3, 30, 700, 4000][usize::try_from(random.next(4)).unwrap()];
                    t += random.next(span);
                    book.tick(origin + secs(t));
                    model.tick(t);
                }
                1 | 2 => {
                    let due = WALL + i64::try_from(random.next(40) * 500).unwrap();
                    let call = set(&id, due, now);
                    if book.apply(&call, origin + secs(t)).is_ok() {
                        model.apply(&call, t);
                    }
                }
                3 => {
                    let call = clear(&id, now);
                    book.apply(&call, origin + secs(t)).unwrap();
                    model.apply(&call, t);
                }
                4 => {
                    let call = time(now);
                    book.apply(&call, origin + secs(t)).unwrap();
                    model.apply(&call, t);
                }
                5 => {
                    book.dismiss(None);
                    model.ringing.clear();
                }
                6 => skew = i64::try_from(random.next(241)).unwrap() - 120,
                _ => {
                    book.tick(origin + secs(t));
                    model.tick(t);
                    let away = random.next(3) * random.next(400);
                    book = restart(&book, origin + secs(t), secs(away));
                    t += away;
                    let waited: Vec<(String, u64)> = model
                        .armed
                        .iter()
                        .filter(|(_, (_, at))| *at <= t)
                        .map(|(id, (_, at))| (id.clone(), t - at))
                        .collect();
                    for (id, late) in waited {
                        model.come(&id, t, late);
                    }
                    model.ringing.retain(|(_, _, until)| *until > t);
                }
            }
            model.check(&book, seed, step);
        }
    }
}

#[test]
fn truncated_and_altered_state_is_refused_without_a_panic() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    book.apply(&set("a\"\\é", WALL + 10, WALL), start).unwrap();
    book.tick(start + secs(10));
    book.apply(&set("a\"\\é", WALL + 500, WALL + 10), start + secs(10))
        .unwrap();
    let text = book.encode(&stamp(1), start + secs(10));
    let (_, saved) = decode(text.as_bytes()).unwrap();
    assert_eq!((saved.alarms.len(), saved.ringing.len()), (1, 1));
    assert_eq!(saved.alarms[0].served, [WALL + 10]);
    for end in 0..text.len() - 1 {
        assert!(decode(&text.as_bytes()[..end]).is_err(), "{end}");
    }
    let mut random = Random(11);
    for _ in 0..30_000 {
        let mut bytes = text.clone().into_bytes();
        for _ in 0..=random.next(3) {
            let at = usize::try_from(random.next(bytes.len() as u64)).unwrap();
            bytes[at] = u8::try_from(random.next(256)).unwrap();
        }
        let _ = decode(&bytes);
    }
    for (from, to) in [
        ("\"version\":1", "\"version\":2"),
        ("\"served\":[", "\"served\":[1,1,"),
        ("\"left_ms\":490000", "\"left_ms\":null"),
        ("\"name\":\"wake up\"", "\"name\":\"a\\n\""),
        ("\"alarms\"", "\"timers\""),
    ] {
        assert!(text.contains(from), "{from} in {text}");
        assert!(decode(text.replacen(from, to, 1).as_bytes()).is_err());
    }
    assert!(decode(&vec![b' '; MAX_BYTES + 1]).is_err());
}

#[test]
fn the_largest_state_fits_the_reader() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    let name = "\u{1d11e}".repeat(64);
    let call = |id: usize, due: i64, now: i64| Call::Set {
        id: format!("{id:\"<64}"),
        due,
        now,
        name: name.clone(),
    };
    for id in 0..MAX_RECORDS {
        for round in 0..=i64::try_from(SERVED).unwrap() {
            let due = WALL + round * 10 + 5;
            book.apply(&call(id, due, due - 5), start).unwrap();
            book.apply(&time(due), start).unwrap();
        }
    }
    for id in 0..MAX_ALARMS {
        book.apply(&call(id, LATEST, LATEST - HORIZON), start)
            .unwrap();
    }
    book.apply(&time(EARLIEST), start).unwrap();
    let text = book.encode(&stamp(u64::MAX), start);
    assert!(text.len() <= MAX_BYTES, "{}", text.len());
    decode(text.as_bytes()).unwrap();
}

fn service(store: Option<Store>) -> (Arc<Timers>, Arc<timers_tests::FakeChimer>) {
    let (timers, chimer) = timers_tests::service(crate::timers::RING_LIMIT);
    timers.enable_alarms(store, LIMIT);
    timers.gate(true);
    (timers, chimer)
}

fn call(timers: &Timers, client: u64, call: Call) -> Result<Result<(), &'static str>, Stale> {
    let (sender, receiver) = mpsc::channel();
    timers.alarm(client, call, Some(answer(sender)))?;
    Ok(receiver.recv_timeout(secs(5)).unwrap())
}

fn answer(sender: mpsc::Sender<Result<(), &'static str>>) -> Answer {
    Box::new(move |result| {
        let _ = sender.send(result);
    })
}

fn stall(timers: &Timers, call: Call) -> mpsc::Sender<()> {
    let (reached, writer) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let held = Box::new(move |_| {
        reached.send(()).unwrap();
        let _ = released.recv_timeout(secs(5));
    });
    timers.alarm(1, call, Some(held)).unwrap();
    writer.recv_timeout(secs(5)).unwrap();
    release
}

#[test]
fn a_later_call_that_replaces_the_state_before_the_write_answers_for_both() {
    let directory = Directory::new();
    let file = directory.0.join("alarms.json");
    let (timers, _) = service(Some(Store::open(file.clone()).unwrap()));
    let release = stall(&timers, time(WALL));
    let (sender, answers) = mpsc::channel();
    for call in [set("a", WALL + 100, WALL), clear("a", WALL + 1)] {
        let (sender, file) = (sender.clone(), file.clone());
        let seen = Box::new(move |result| {
            let (_, saved) = decode(&fs::read(&file).unwrap()).unwrap();
            let armed = saved.alarms.iter().filter(|a| a.armed.is_some()).count();
            sender.send((result, armed)).unwrap();
        });
        timers.alarm(1, call, Some(seen)).unwrap();
    }
    release.send(()).unwrap();
    for _ in 0..2 {
        assert_eq!(answers.recv_timeout(secs(5)).unwrap(), (Ok(()), 0));
    }
    timers.close();
}

#[test]
fn no_more_than_the_bound_of_answers_waits_for_the_disk() {
    let directory = Directory::new();
    let file = directory.0.join("alarms.json");
    let (timers, _) = service(Some(Store::open(file.clone()).unwrap()));
    let release = stall(&timers, time(WALL));
    let (sender, answers) = mpsc::channel();
    let due = |n: usize| WALL + 100 + i64::try_from(n).unwrap();
    for n in 0..MAX_WAITING {
        let call = set("a", due(n), WALL);
        timers.alarm(1, call, Some(answer(sender.clone()))).unwrap();
    }
    assert!(answers.try_recv().is_err());
    let (refused, answered) = mpsc::channel();
    let over = set("b", WALL + 100, WALL);
    timers.alarm(1, over, Some(answer(refused))).unwrap();
    assert_eq!(
        answered.try_recv().unwrap(),
        Err("too many calls wait for the disk")
    );
    assert!(timers.describe().contains("alarms: 1 armed"));
    timers.alarm(1, set("c", WALL + 100, WALL), None).unwrap();
    assert!(timers.describe().contains("alarms: 2 armed"));
    release.send(()).unwrap();
    for _ in 0..MAX_WAITING {
        assert_eq!(answers.recv_timeout(secs(5)).unwrap(), Ok(()));
    }
    call(&timers, 1, set("b", WALL + 100, WALL))
        .unwrap()
        .unwrap();
    timers.close();
    assert!(timers.wait_closed(Instant::now() + secs(5)));
}

#[test]
fn a_last_state_that_is_not_written_is_reported_at_the_close() {
    let directory = Directory::new();
    let file = directory.0.join("none").join("alarms.json");
    let (timers, _) = service(Some(Store::open(file).unwrap()));
    assert_eq!(
        call(&timers, 1, set("a", WALL + 100, WALL)).unwrap(),
        Err("armed, not saved")
    );
    timers.close();
    assert!(!timers.wait_closed(Instant::now() + secs(5)));
}

#[test]
fn a_clock_set_back_leaves_a_state_that_a_restart_takes() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    book.apply(&set("a", WALL + HORIZON, WALL), start).unwrap();
    book.apply(&time(WALL - 60), start).unwrap();
    let restored = restart(&book, start, secs(1));
    assert_eq!(armed(&restored)["a"], WALL + HORIZON);
    book.apply(&set("b", LATEST, LATEST - HORIZON), start)
        .unwrap();
    book.apply(&time(EARLIEST), start).unwrap();
    assert_eq!(armed(&restart(&book, start, secs(1)))["b"], LATEST);
}

#[test]
fn whatever_the_calls_and_the_clock_do_the_reader_takes_the_state() {
    for seed in 0..200 {
        let mut random = Random(seed);
        let start = Instant::now();
        let mut book = Book::new(LIMIT);
        let mut t = 0;
        let mut wall = WALL;
        for step in 0..300 {
            let id = format!("{}", random.next(40));
            match random.next(10) {
                0 => wall = [EARLIEST, LATEST, WALL][usize::try_from(random.next(3)).unwrap()],
                1 => {
                    let jump = i64::try_from(random.next(2_000_000)).unwrap() - 1_000_000;
                    wall = (wall + jump).clamp(EARLIEST, LATEST);
                }
                2 => {
                    t += random.next(900);
                    book.tick(start + secs(t));
                }
                3 => {
                    let _ = book.apply(&clear(&id, wall), start + secs(t));
                }
                4 => {
                    let _ = book.apply(&time(wall), start + secs(t));
                }
                _ => {
                    let span = HORIZON.unsigned_abs();
                    let ahead = [1, span, 1 + random.next(span)];
                    let ahead = ahead[usize::try_from(random.next(3)).unwrap()];
                    let due = wall + i64::try_from(ahead).unwrap();
                    let _ = book.apply(&set(&id, due, wall), start + secs(t));
                }
            }
            let text = book.encode(&stamp(0), start + secs(t));
            let (_, saved) =
                decode(text.as_bytes()).unwrap_or_else(|e| panic!("seed {seed} step {step}: {e}"));
            let (kept, _) = Book::restore(LIMIT, saved, Duration::ZERO, start + secs(t));
            assert_eq!(armed(&kept), armed(&book), "seed {seed} step {step}");
        }
    }
}

#[test]
fn the_thirty_third_ringing_alarm_takes_the_place_of_the_oldest() {
    let start = Instant::now();
    let mut book = Book::new(LIMIT);
    for n in 0..MAX_ALARMS {
        let due = WALL + 1 + i64::try_from(n).unwrap();
        book.apply(&set(&format!("{n:02}"), due, WALL), start)
            .unwrap();
    }
    for n in 0..MAX_ALARMS {
        book.tick(start + secs(1 + n as u64));
    }
    assert_eq!(book.counts(), (0, MAX_RINGING));
    let wall = WALL + 100;
    book.apply(&set("one more", wall + 1, wall), start + secs(100))
        .unwrap();
    assert_eq!(book.tick(start + secs(101)).rang, 1);
    let ids: Vec<String> = ringing(&book).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), MAX_RINGING);
    assert!(!ids.contains(&"00".to_string()) && ids.contains(&"one more".to_string()));
}

fn ring(timers: &Timers) {
    call(timers, 1, set("a", WALL + 100, WALL))
        .unwrap()
        .unwrap();
    call(timers, 1, time(WALL + 100)).unwrap().unwrap();
}

#[test]
fn a_closing_agent_answers_a_call() {
    let (timers, _) = service(None);
    timers.close();
    assert_eq!(
        call(&timers, 1, time(WALL)),
        Ok(Err("the device is stopping"))
    );
}

#[test]
fn every_dismissal_silences_a_ringing_alarm() {
    for by in [
        Dismissal::Action,
        Dismissal::WakeWord,
        Dismissal::Console,
        Dismissal::Button,
        Dismissal::StopWord,
        Dismissal::TopTap,
    ] {
        let (timers, chimer) = service(None);
        let before = Instant::now();
        ring(&timers);
        timers_tests::wait("the melody", || {
            chimer.sounds().contains(&Sound::Finished(0))
        });
        assert!(matches!(
            timers.light(Instant::now()),
            crate::timers::Light::Ringing(_)
        ));
        assert!(!timers.dismiss_before(by, before, &|| true));
        assert!(
            timers.dismiss_before(by, Instant::now(), &|| true),
            "{by:?}"
        );
        assert_eq!(timers.light(Instant::now()), crate::timers::Light::None);
        assert!(timers.describe().ends_with("alarms: 0 armed, 0 ringing"));
        timers.close();
    }
}

#[test]
fn an_alarm_makes_no_cue_and_no_countdown_and_rings_only_unmuted() {
    let (timers, chimer) = service(None);
    call(&timers, 1, set("a", WALL + 60, WALL))
        .unwrap()
        .unwrap();
    assert_eq!(timers.light(Instant::now()), crate::timers::Light::None);
    assert!(chimer.sounds().is_empty());
    timers.gate(false);
    call(&timers, 1, time(WALL + 60)).unwrap().unwrap();
    assert!(!timers.dismiss(Dismissal::StopWord));
    assert!(!timers.dismiss(Dismissal::WakeWord));
    assert!(chimer.sounds().is_empty());
    assert!(timers.describe().ends_with("alarms: 0 armed, 1 ringing"));
    timers.close();
}

#[test]
fn a_call_from_an_older_connection_is_refused() {
    let (timers, _) = service(None);
    call(&timers, 5, set("a", WALL + 100, WALL))
        .unwrap()
        .unwrap();
    assert_eq!(call(&timers, 4, clear("a", WALL + 1)), Err(Stale));
    assert!(timers.describe().contains("alarms: 1 armed"));
    assert!(
        call(&timers, 9, set("", WALL + 100, WALL))
            .unwrap()
            .is_err()
    );
    call(&timers, 5, clear("a", WALL + 1)).unwrap().unwrap();
    call(&timers, 6, time(WALL + 2)).unwrap().unwrap();
    assert_eq!(call(&timers, 5, time(WALL + 3)), Err(Stale));
    timers.close();
}

#[test]
fn success_means_on_disk_and_a_failed_write_is_tried_again() {
    let directory = Directory::new();
    let folder = directory.0.join("state");
    let file = folder.join("alarms.json");
    let (timers, _) = service(Some(Store::open(file.clone()).unwrap()));
    let armed_on_disk = || {
        let (_, saved) = decode(&fs::read(&file).unwrap()).unwrap();
        saved.alarms.iter().filter(|a| a.armed.is_some()).count()
    };
    let wake = set("a", WALL + 100, WALL);
    for _ in 0..2 {
        assert_eq!(
            call(&timers, 1, wake.clone()).unwrap(),
            Err("armed, not saved")
        );
    }
    assert!(timers.describe().contains("alarms: 1 armed"));
    fs::create_dir(&folder).unwrap();
    call(&timers, 1, wake.clone()).unwrap().unwrap();
    assert_eq!(armed_on_disk(), 1);
    call(&timers, 1, wake.clone()).unwrap().unwrap();
    fs::remove_dir_all(&folder).unwrap();
    assert_eq!(
        call(&timers, 1, clear("a", WALL + 1)).unwrap(),
        Err("cleared, not saved")
    );
    assert_eq!(
        call(&timers, 1, clear("a", WALL + 2)).unwrap(),
        Err("cleared, not saved")
    );
    fs::create_dir(&folder).unwrap();
    call(&timers, 1, clear("a", WALL + 3)).unwrap().unwrap();
    assert_eq!(armed_on_disk(), 0);
    timers.close();
}

#[test]
fn a_restart_keeps_what_was_answered_and_a_dismissal() {
    let directory = Directory::new();
    let file = directory.0.join("alarms.json");
    let open = || Store::open(file.clone()).unwrap();
    let (first, _) = service(Some(open()));
    ring(&first);
    call(&first, 1, set("b", WALL + 900, WALL + 100))
        .unwrap()
        .unwrap();
    let (second, _) = service(Some(open()));
    assert!(second.describe().ends_with("alarms: 1 armed, 1 ringing"));
    assert!(second.dismiss(Dismissal::Console));
    timers_tests::wait("the dismissal", || {
        decode(&fs::read(&file).unwrap()).is_ok_and(|(_, s)| s.ringing.is_empty())
    });
    let (third, _) = service(Some(open()));
    assert!(third.describe().ends_with("alarms: 1 armed, 0 ringing"));
    call(&third, 1, set("a", WALL + 100, WALL + 50))
        .unwrap()
        .unwrap();
    assert!(third.describe().ends_with("alarms: 1 armed, 0 ringing"));
    for timers in [first, second, third] {
        timers.close();
    }
}

#[test]
fn a_slow_read_does_not_move_the_time_of_an_alarm() {
    let directory = Directory::new();
    let file = directory.0.join("alarms.json");
    let left = || {
        let (stamp, saved) = decode(&fs::read(&file).unwrap()).unwrap();
        u128::from(stamp.clock_ms) + saved.alarms[0].armed.unwrap().1.as_millis()
    };
    let (first, _) = service(Some(Store::open(file.clone()).unwrap()));
    call(&first, 1, set("a", WALL + 600, WALL))
        .unwrap()
        .unwrap();
    first.close();
    assert!(first.wait_closed(Instant::now() + secs(5)));
    let before = left();
    READ_TAKES.set(secs(1));
    let (second, _) = service(Some(Store::open(file.clone()).unwrap()));
    READ_TAKES.set(Duration::ZERO);
    second.close();
    assert!(second.wait_closed(Instant::now() + secs(5)));
    assert!(left().abs_diff(before) < 100, "{} {before}", left());
}

#[test]
fn the_file_is_private_and_a_link_is_not_followed() {
    let directory = Directory::new();
    let file = directory.0.join("alarms.json");
    fs::write(&file, "old").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let (timers, _) = service(Some(Store::open(file.clone()).unwrap()));
    call(&timers, 1, set("a", WALL + 100, WALL))
        .unwrap()
        .unwrap();
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    timers.close();
    let link = directory.0.join("link.json");
    symlink(&file, &link).unwrap();
    assert!(Store::open(link).unwrap().load().is_none());
    assert!(Store::open(file).unwrap().load().is_some());
}

#[test]
fn the_actions_are_listed_with_their_arguments_and_a_status() {
    let entities: Vec<Vec<u8>> = actions::entities(crate::api::fnv1_hash).collect();
    assert_eq!(entities.len(), 3);
    let mut arguments = 0;
    for field in Fields::new(&entities[0]) {
        match field.unwrap() {
            (1, Value::Bytes(name)) => assert_eq!(name, b"alarm_set"),
            (2, Value::Fixed32(key)) => assert_eq!(key, crate::api::fnv1_hash("alarm_set")),
            (3, Value::Bytes(_)) => arguments += 1,
            (4, Value::Varint(supports)) => assert_eq!(supports, 100),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(arguments, 4);
}

fn request(action: &str, call_id: u64, arguments: &[Vec<u8>]) -> Vec<u8> {
    let mut message = Message::default().fixed32(1, crate::api::fnv1_hash(action));
    for argument in arguments {
        message = message.bytes(2, argument);
    }
    message.uint(3, call_id).into_bytes()
}

fn integer(value: i64) -> Vec<u8> {
    let zigzag = ((value << 1) ^ (value >> 63)) as u64;
    Message::default().uint(5, zigzag).into_bytes()
}

fn string(value: &str) -> Vec<u8> {
    Message::default().string(4, value).into_bytes()
}

#[test]
fn a_call_is_answered_and_a_malformed_one_is_refused_without_a_panic() {
    let (timers, _) = service(None);
    let link = actions::Link::attach(Arc::clone(&timers), 1).unwrap();
    let send = |payload: Vec<u8>| link.receive(crate::api::fnv1_hash, &payload);
    let good = [
        string("a"),
        integer(WALL + 60),
        integer(WALL),
        string("tea"),
    ];
    send(request("alarm_set", 7, &good)).unwrap().unwrap();
    let done = Message::default().uint(1, 7).bool(2, true).into_bytes();
    assert_eq!(link.next(), Some(done));
    let refused = |payload: Vec<u8>, reason: &str| {
        send(payload).unwrap().unwrap();
        let expected = Message::default().uint(1, 8).string(3, reason);
        assert_eq!(link.next(), Some(expected.into_bytes()));
    };
    refused(request("alarm_set", 8, &good[..3]), "wrong arguments");
    refused(
        request("alarm_set", 8, &[good.to_vec(), vec![integer(1)]].concat()),
        "wrong arguments",
    );
    refused(request("alarm_time", 8, &[string("1")]), "wrong arguments");
    refused(
        request("alarm_clear", 8, &[integer(1), integer(WALL)]),
        "wrong arguments",
    );
    let mut now = Message::default()
        .uint(2, WALL as u64 + (1 << 32))
        .into_bytes();
    refused(request("alarm_time", 8, &[now]), "wrong arguments");
    now = integer(WALL + (1 << 32));
    refused(request("alarm_time", 8, &[now]), "wrong arguments");
    let mut twice = integer(WALL);
    twice.extend(integer(WALL + 1));
    refused(request("alarm_time", 8, &[twice]), "wrong arguments");
    let mut both = Message::default().uint(2, 1).into_bytes();
    both.extend(integer(WALL));
    refused(request("alarm_time", 8, &[both]), "wrong arguments");
    refused(
        request(
            "alarm_time",
            8,
            &[Message::default().uint(2, -1i64 as u64).into_bytes()],
        ),
        "now is not a time this device accepts",
    );
    let same = [integer(WALL), integer(WALL)].concat();
    send(request("alarm_time", 7, &[same])).unwrap().unwrap();
    assert_eq!(
        link.next(),
        Some(Message::default().uint(1, 7).bool(2, true).into_bytes())
    );
    for id in [1 << 32, (1 << 32) + 7, u64::MAX] {
        assert!(send(request("alarm_time", id, &[integer(WALL)])).is_err());
        assert_eq!(link.next(), None);
    }
    refused(request("alarm_snooze", 8, &[]), "unknown action");
    refused(
        [request("alarm_time", 8, &[]), vec![0x12, 0x00]].concat(),
        "now is not a time this device accepts",
    );
    send(request("alarm_time", 0, &[integer(WALL)]))
        .unwrap()
        .unwrap();
    assert_eq!(link.next(), None);
    for broken in [vec![0x08, 1], vec![0x12, 200, 1], vec![0x12, 2, 0x20, 1]] {
        assert!(send(broken.clone()).is_err(), "{broken:?}");
    }
    let mut random = Random(3);
    for _ in 0..20_000 {
        let mut payload = request("alarm_set", 1, &good);
        for _ in 0..=random.next(4) {
            let at = usize::try_from(random.next(payload.len() as u64)).unwrap();
            payload[at] = u8::try_from(random.next(256)).unwrap();
        }
        payload.truncate(usize::try_from(random.next(payload.len() as u64 + 1)).unwrap());
        let _ = send(payload);
        while link.next().is_some() {}
    }
    timers.close();
}
