use crate::{
    proto::Message,
    source::Source,
    timer_state::{self, MAX_BYTES, Stamp},
    timers::{self, Book, Light, MAX_ID_BYTES, MAX_NAME_CHARS, MAX_RINGING, MAX_TIMERS},
};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(300);
const HOUR: u32 = 3600;

fn stamp(source: &mut Source) -> Stamp {
    let boot = source.pick(&["", "0f-1e", "ab"]);
    Stamp {
        boot: boot.into(),
        clock_ms: source.number(),
        wall_ms: source
            .bool()
            .then(|| 1_767_225_600_000 + source.number() / 2),
    }
}

fn payload(source: &mut Source) -> Vec<u8> {
    let raw = source.below(16);
    if raw == 0 {
        return source.block().to_vec();
    }
    let id = match raw {
        1 => source.block().to_vec(),
        2 => vec![b'"'; MAX_ID_BYTES],
        _ => format!("t{}", source.below(80)).into_bytes(),
    };
    let name = match source.below(4) {
        0 => source.block().to_vec(),
        1 => "\u{10ffff}".repeat(80).into_bytes(),
        _ => b"tea".to_vec(),
    };
    let time = |source: &mut Source| match source.below(4) {
        0 => source.number(),
        _ => u64::from(source.byte()),
    };
    Message::default()
        .uint(1, u64::from(source.byte() % 5))
        .bytes(2, &id)
        .bytes(3, &name)
        .uint(4, time(source))
        .uint(5, time(source))
        .bool(6, source.bool())
        .into_bytes()
}

fn check(book: &Book, now: Instant, stamp: &Stamp) {
    let (running, paused, ringing) = book.counts();
    assert!(running + paused <= MAX_TIMERS && ringing <= MAX_RINGING);
    assert_eq!(book.is_ringing(), ringing != 0);
    match book.light(now) {
        Light::None => assert_eq!(ringing, 0),
        Light::Countdown(modules) => {
            assert!((1..=timers::LIGHT_MODULES).contains(&modules));
            assert!(ringing == 0 && running != 0);
        }
        Light::Ringing(step) => assert!(step < timers::LIGHT_STEPS && ringing != 0),
    }
    let snapshot = book.snapshot(now);
    let text = timer_state::encode(stamp, &snapshot);
    assert!(text.len() <= MAX_BYTES, "the state does not fit its file");
    let read = timer_state::decode(text.as_bytes());
    assert_eq!(read, Ok((stamp.clone(), snapshot)));
}

pub fn events(data: &[u8]) {
    let mut source = Source::new(data);
    let stamp = stamp(&mut source);
    let mut now = Instant::now();
    let mut book = Book::new(LIMIT);
    while !source.is_empty() {
        match source.below(16) {
            0 => now += Duration::from_secs(u64::from(source.u32() % HOUR)),
            1 => {
                book.dismiss();
                assert!(!book.is_ringing());
            }
            2 => {
                let elapsed = Duration::from_secs(source.number());
                book = Book::restore(LIMIT, book.snapshot(now), elapsed, now);
            }
            3 => {
                book.tick(now);
                assert!(book.next().is_none_or(|next| next > now));
            }
            _ => {
                if let Ok(Ok(event)) = timers::decode(&payload(&mut source)) {
                    assert!(timers::valid_id(&event.id));
                    assert!(event.name.chars().count() <= MAX_NAME_CHARS);
                    assert_eq!(timers::clean_name(&event.name), event.name);
                    let _ = book.apply(event, now);
                }
            }
        }
    }
    check(&book, now, &stamp);
}

const WORDS: [&str; 31] = [
    "{",
    "}",
    "[",
    "]",
    ",",
    ":",
    "\"",
    "\\",
    "\\u0041",
    "\\ud83d\\ude00",
    "\\ud83d",
    " ",
    "null",
    "true",
    "false",
    "\"version\":1",
    "\"boot\":\"ab\"",
    "\"clock_ms\":5",
    "\"wall_ms\":null",
    "\"timers\":[",
    "\"ringing\":[",
    "{\"id\":\"a\",\"name\":\"tea\",\"total_seconds\":9,\"remaining_ms\":9000,\"active\":true}",
    "{\"id\":\"b\",\"name\":\"\",\"left_ms\":7}",
    "\"id\":",
    "\"name\":",
    "\"total_seconds\":",
    "\"remaining_ms\":",
    "\"active\":",
    "\"left_ms\":",
    "0",
    "7",
];

pub fn state(data: &[u8]) {
    let mut source = Source::new(data);
    let text = match source.below(4) {
        0 => source.rest().to_vec(),
        1 => source.text(&WORDS).into_bytes(),
        kind => {
            let mut list = |entry: fn(usize) -> String| -> String {
                let count = source.below(36);
                (0..count).map(entry).collect::<Vec<_>>().join(",")
            };
            let timers = list(|index| {
                format!(
                    "{{\"id\":\"t{index}\",\"name\":\"tea\",\"total_seconds\":9,\"remaining_ms\":{},\"active\":true}}",
                    index * 270
                )
            });
            let ringing =
                list(|index| format!("{{\"id\":\"r{index}\",\"name\":\"\",\"left_ms\":{index}}}"));
            let mut text = format!(
                "{{\"version\":1,\"boot\":\"ab\",\"clock_ms\":{},\"wall_ms\":null,\"timers\":[{timers}],\"ringing\":[{ringing}]}}\n",
                source.number()
            )
            .into_bytes();
            if kind == 2 {
                let at = source.u16() as usize % text.len();
                text[at] = source.byte();
            }
            text
        }
    };
    let Ok((stamp, snapshot)) = timer_state::decode(&text) else {
        return;
    };
    assert!(snapshot.timers.len() <= MAX_TIMERS && snapshot.ringing.len() <= MAX_RINGING);
    let again = timer_state::encode(&stamp, &snapshot);
    assert_eq!(
        timer_state::decode(again.as_bytes()),
        Ok((stamp.clone(), snapshot.clone()))
    );
    let now = Instant::now();
    for elapsed in [0, 5, u64::MAX] {
        let book = Book::restore(LIMIT, snapshot.clone(), Duration::from_millis(elapsed), now);
        check(&book, now, &stamp);
    }
}
