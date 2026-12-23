use super::packet::probe::encode;
use crate::source::Source;
use opendot_peripherals::{
    improv::{
        Attempt, Session, State,
        gatt::{Connection, advertisement},
    },
    input::{Action, Button, Event},
};
use std::time::Duration;

const WINDOW: Duration = Duration::from_secs(300);
const APPROVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Hand {
    down: Option<Duration>,
    held: Option<Duration>,
    tapped: Option<Duration>,
}

impl Hand {
    fn tick(&mut self, now: Duration) {
        if self.held.is_some_and(|held| now >= held + WINDOW) {
            *self = Self::default();
        }
    }

    fn see(&mut self, now: Duration, event: Event) {
        self.tick(now);
        match event {
            Event::Button(Button::Action, Action::Press) => match self.down {
                None => self.down = Some(now),
                Some(_) => *self = Self::default(),
            },
            Event::Button(Button::Action, Action::Release) => {
                let Some(start) = self.down.take() else {
                    return;
                };
                let length = now - start;
                if length >= Duration::from_secs(5) {
                    let long = length > Duration::from_secs(15);
                    self.held = (self.held.is_none() && !long).then_some(now);
                    self.tapped = None;
                } else if length <= Duration::from_secs(1) {
                    self.tapped = Some(now);
                }
            }
            Event::Button(Button::Mute, _) | Event::MuteSwitch(_) => self.down = None,
            Event::Lost => *self = Self::default(),
            Event::Button(..) => {}
        }
    }

    fn open(&self, now: Duration) -> bool {
        self.held
            .is_some_and(|held| now >= held && now < held + WINDOW)
    }

    fn approved(&self, now: Duration) -> bool {
        self.open(now)
            && self.tapped.is_some_and(|tapped| {
                now < tapped + APPROVAL && self.held.is_some_and(|held| tapped >= held)
            })
    }

    fn check(&self, now: Duration, state: Option<State>) {
        assert!(
            state.is_none() || self.open(now),
            "open without a long press"
        );
        assert!(
            state != Some(State::Authorized) || self.approved(now),
            "nobody approved"
        );
    }
}

fn wait(source: &mut Source) -> Duration {
    match source.below(8) {
        0..=2 => Duration::from_millis(u64::from(source.byte())),
        3 => Duration::from_millis(500),
        4 => Duration::from_secs(6),
        5 => Duration::from_secs(source.below(70) as u64),
        6 => Duration::from_secs(source.below(310) as u64),
        _ => Duration::from_millis(1),
    }
}

fn event(source: &mut Source) -> Event {
    let actions = [Action::Press, Action::Release, Action::Repeat];
    match source.below(16) {
        0 => Event::Lost,
        1 => Event::MuteSwitch(source.bool()),
        2 => Event::Button(source.pick(&Button::ALL), source.pick(&actions)),
        other => Event::Button(Button::Action, actions[other % 2]),
    }
}

fn opened(session: &mut Session, hand: &mut Hand, now: &mut Duration) {
    let long = Duration::from_secs(6);
    let short = Duration::from_millis(200);
    for (pause, action) in [
        (short, Action::Press),
        (long, Action::Release),
        (short, Action::Press),
        (short, Action::Release),
    ] {
        *now += pause;
        let event = Event::Button(Button::Action, action);
        session.input(*now, event);
        hand.see(*now, event);
    }
    assert_eq!(session.poll(*now), Some(State::Authorized));
}

pub fn gestures(data: &[u8]) {
    let mut source = Source::new(data);
    let mut session = Session::default();
    let mut hand = Hand::default();
    let mut now = Duration::from_secs(10);
    let mut attempts: Vec<Attempt> = Vec::new();
    while !source.is_empty() {
        now += wait(&mut source);
        match source.below(8) {
            0..=4 => {
                let event = event(&mut source);
                let assist = session.route(now, event);
                hand.see(now, event);
                let state = session.poll(now);
                assert!(!assist || state.is_none(), "a press did two things");
            }
            5 => {
                let mut packet = encode(1, b"home", b"a passphrase");
                if source.bool() {
                    packet[usize::from(source.byte()) % 20] ^= source.byte();
                }
                let allowed = hand.approved(now) && hand.down.is_none();
                if let Ok((attempt, settings)) = session.begin(now, &packet) {
                    assert!(allowed, "settings taken without approval");
                    assert!((1..=32).contains(&settings.ssid.len()));
                    assert!((8..=63).contains(&settings.passphrase.len()));
                    assert!(session.active(now, &attempt));
                    assert!(attempts.iter().all(|old| !session.active(now, old)));
                    attempts.push(attempt);
                    attempts.truncate(8);
                }
            }
            6 if !attempts.is_empty() => {
                let attempt = attempts.swap_remove(source.below(attempts.len()));
                let live = session.active(now, &attempt);
                let kept = source.bool();
                let done = session.finish(now, attempt, kept);
                assert_eq!(done.is_ok(), live && kept);
                if done.is_ok() {
                    assert_eq!(done, Ok((State::Provisioned, [1, 0, 1])));
                    assert_eq!(session.poll(now), None);
                    hand = Hand::default();
                }
            }
            7 if source.below(16) == 0 => {
                let back = now.saturating_sub(Duration::from_nanos(source.number()));
                if back < now {
                    session.poll(now);
                    assert_eq!(session.poll(back), None);
                    hand = Hand::default();
                }
            }
            _ => {}
        }
        hand.tick(now);
        let state = session.poll(now);
        hand.check(now, state);
        assert_eq!(state.is_some(), hand.open(now));
    }
}

fn pdu(source: &mut Source, next: usize) -> Vec<u8> {
    let handle = match source.below(4) {
        0 => source.u16(),
        1 => 13,
        _ => u16::from(source.byte() % 20),
    }
    .to_le_bytes();
    let packet = encode(1, b"home", b"a passphrase");
    let mut out = match source.below(16) {
        0 => return source.block().to_vec(),
        1 => vec![2],
        2 => vec![10],
        3 => vec![0x18, source.byte() % 3],
        4 | 5 => vec![source.pick(&[4, 6, 8, 16]), 1, 0],
        6 | 7 => {
            let mut out = vec![0x12, source.pick(&[8, 11, 16]), 0, source.byte() % 3, 0];
            out.truncate(3 + source.below(8));
            return out;
        }
        8 => [&[0x12, 13, 0][..], &packet].concat(),
        9..=11 => {
            let cut = source.below(packet.len() + 1);
            let (at, piece) = match source.below(3) {
                0 => (cut, &packet[cut..]),
                1 => (0, &packet[..cut]),
                _ => (next, &packet[..cut]),
            };
            return [&[0x16, 13, 0, at as u8, 0][..], piece].concat();
        }
        12 => vec![0x52],
        13 => vec![0x16],
        _ => vec![0x12],
    };
    out.extend(handle);
    if source.bool() {
        out.extend(source.block());
    }
    out
}

pub fn server(data: &[u8]) {
    let mut source = Source::new(data);
    let mut session = Session::default();
    let mut hand = Hand::default();
    let mut now = Duration::from_secs(10);
    opened(&mut session, &mut hand, &mut now);
    let mut connection = Connection::accept(&mut session, now).unwrap();
    let mut attempts: Vec<Attempt> = Vec::new();
    let mut mtu = 23;
    let mut next = 0;
    let mut finished = false;
    while !source.is_empty() {
        now += wait(&mut source);
        let updates = match source.below(8) {
            0 | 1 => {
                let event = event(&mut source);
                let updates = connection.input(now, event);
                hand.see(now, event);
                updates
            }
            2 if !attempts.is_empty() => {
                let attempt = attempts.swap_remove(source.below(attempts.len()));
                let live = connection.active(now, &attempt);
                let kept = source.bool();
                let updates = connection.finish(now, attempt, kept);
                if live && kept {
                    assert_eq!(connection.state(), None);
                    finished = true;
                }
                updates
            }
            3 => connection.poll(now),
            _ => {
                let pdu = pdu(&mut source, next);
                let mut begun = None;
                let mut out = connection.request(now, &pdu, |attempt, settings| {
                    assert_eq!(
                        (settings.ssid, settings.passphrase),
                        (&b"home"[..], &b"a passphrase"[..])
                    );
                    begun = Some(attempt);
                });
                if let Some(attempt) = begun {
                    assert!(
                        hand.approved(now) && hand.down.is_none(),
                        "started without approval"
                    );
                    assert!(connection.active(now, &attempt));
                    assert!(attempts.iter().all(|old| !connection.active(now, old)));
                    attempts.push(attempt);
                    attempts.truncate(8);
                }
                let answered =
                    connection.state().is_some() && pdu.first().is_some_and(|op| op & 0x40 == 0);
                if answered {
                    let reply = out.remove(0);
                    assert!(!reply.is_empty() && reply.len() <= mtu.max(5));
                    if reply[0] == 1 {
                        assert_eq!((reply.len(), reply[1]), (5, pdu[0]));
                    }
                    if reply[0] == 0x17 {
                        assert!(
                            hand.approved(now) && hand.down.is_none(),
                            "queued without approval"
                        );
                        assert_eq!((pdu[0], &reply[1..]), (0x16, &pdu[1..]));
                        assert_eq!(pdu[1..3], [13, 0]);
                        let at = usize::from(u16::from_le_bytes([pdu[3], pdu[4]]));
                        assert!(at == 0 || at == next, "a gap in the queued packet");
                        next = at + pdu.len() - 5;
                        assert!(next <= 100, "the queued packet is too long");
                    } else if matches!(pdu[0], 0x16 | 0x18) {
                        next = 0;
                    }
                    if reply[0] == 3 {
                        assert_eq!(mtu, 23, "the size was agreed twice");
                        mtu = usize::from(u16::from_le_bytes([pdu[1], pdu[2]])).min(247);
                    }
                }
                out
            }
        };
        for update in updates {
            assert!(update.len() <= mtu && update[0] == 0x1b && matches!(update[1], 7 | 10 | 15));
        }
        if finished {
            assert_eq!(connection.state(), None);
        } else {
            hand.check(now, connection.state());
        }
        if let Some(state) = connection.state() {
            assert_eq!(advertisement(state)[25], state as u8);
        }
    }
    drop(connection);
    assert_eq!(
        session.poll(now),
        None,
        "the window outlived the connection"
    );
}
