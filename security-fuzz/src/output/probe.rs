use super::*;
use crate::source::Source;

#[derive(Default)]
struct Heard(Mutex<Vec<String>>);

impl Playback for Heard {
    fn announce(&self, url: &str, _: Order) -> Result<(), String> {
        self.0.lock().unwrap().push(format!("announce {url}"));
        Ok(())
    }

    fn play(&self, url: &str, _: Order) -> Result<(), String> {
        self.0.lock().unwrap().push(format!("play {url}"));
        Err("refused".into())
    }

    fn enqueue(&self, url: &str, _: Order) -> Result<(), String> {
        self.0.lock().unwrap().push(format!("enqueue {url}"));
        Ok(())
    }

    fn transport(&self, _: Transport) {
        self.0.lock().unwrap().push("transport".into());
    }

    fn stop(&self) {
        self.0.lock().unwrap().push("stop".into());
    }
}

fn obeyed(request: &Request, before: Level) -> Level {
    let percent = match request.volume {
        Some(volume) => {
            assert!((0.0..=1.0).contains(&volume), "a volume out of range");
            (volume * 100.0).round() as i32
        }
        None => i32::from(before.percent),
    };
    let (step, muted) = match request.command {
        Some(3) => (0, true),
        Some(4) => (0, false),
        Some(6) => (5, before.muted),
        Some(7) => (-5, before.muted),
        Some(0..=2 | 5 | 9..=11) | None => (0, before.muted),
        Some(other) => panic!("the unknown command {other} was taken"),
    };
    Level {
        percent: (percent + step).clamp(0, 100) as u8,
        muted,
    }
}

const KEY: u32 = 0x0102_0304;

fn deliver(output: &Output, payload: &[u8], plays: bool) {
    let heard = Heard::default();
    let mut link = output.attach().expect("a socket pair");
    link.subscribe();
    let before = output.level();
    let player: Option<&dyn Playback> = if plays { Some(&heard) } else { None };
    let result = link.receive(KEY, payload, player);
    let after = output.level();
    assert!(after.percent <= 100);
    let heard = heard.0.into_inner().unwrap();
    assert!(heard.len() <= 1);
    match (Request::parse(payload), result) {
        (Err(_), Err(_)) => {
            assert!(heard.is_empty());
            assert_eq!(before, after);
        }
        (Ok(request), Ok(())) => {
            let addressed = (request.key, request.device) == (KEY, 0);
            if !addressed || request.check(plays).is_err() || request.media.is_some() {
                assert_eq!(before, after);
            } else {
                assert_eq!(after, obeyed(&request, before));
            }
            let steers = matches!(request.command, Some(0 | 1 | 5 | 9..=11));
            if !addressed || !plays || request.check(true).is_err() {
                assert!(heard.is_empty());
            } else if steers {
                assert_eq!(heard, ["transport"]);
            }
        }
        _ => panic!("the link and the parser disagree"),
    }
    let (_, report) = link.pending().expect("a report after a subscription");
    assert_eq!(report.level, after);
}

pub fn raw(data: &[u8]) {
    deliver(&Output::default(), data, data.len().is_multiple_of(2));
}

pub fn commands(data: &[u8]) {
    let mut source = Source::new(data);
    let output = Output::default();
    let plays = source.bool();
    while !source.is_empty() {
        let mut message = Message::default();
        for _ in 0..source.below(12) {
            message = match source.byte() % 12 {
                0 => message.fixed32(1, source.u32()),
                1 | 2 => message.fixed32(1, KEY),
                3 => message.uint(2, source.number()).uint(3, source.number()),
                4 => message.uint(2, 1).uint(3, u64::from(source.byte() % 13)),
                5 => message.uint(4, 1).fixed32(5, source.u32()),
                6 => message.uint(4, 1).float(5, f32::from(source.byte()) / 100.0),
                7 => message.uint(6, 1).bytes(7, source.block()),
                8 => message.uint(6, 1).string(7, &source.text(&["http://", "a", "/"])),
                9 => message.bool(8, source.bool()).bool(9, source.bool()),
                10 => message.uint(10, source.number()),
                _ => message.bytes(1 + u32::from(source.byte() % 12), source.block()),
            };
        }
        deliver(&output, &message.into_bytes(), plays);
    }
}
