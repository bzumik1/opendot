use super::*;
use crate::{
    source::Source,
    speech::{Completion, Feed},
};
use std::sync::{
    Mutex as StdMutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

const NEVER: Duration = Duration::from_secs(3600);
const URLS: [&str; 4] = ["http://192.0.2.1/a.wav", "https://192.0.2.1/b.wav", "", "x"];

#[derive(Default)]
struct Room {
    serial: AtomicU64,
    busy: AtomicBool,
    broken: AtomicBool,
    refuses: AtomicBool,
    pending: StdMutex<Vec<Completion>>,
    longest: AtomicU64,
}

impl Room {
    fn settle(&self, end: End) {
        for done in self.pending.lock().unwrap().drain(..) {
            done.finish(end);
        }
        self.busy.store(false, Ordering::Relaxed);
    }
}

impl Speaker for Room {
    fn speak(&self, urls: &[&str], _: Order, done: Completion) -> Result<u64, String> {
        assert!((1..=2).contains(&urls.len()));
        assert!(urls.iter().all(|url| !url.is_empty()));
        if self.refuses.load(Ordering::Relaxed) {
            return Err("refused".into());
        }
        let mut pending = self.pending.lock().unwrap();
        pending.clear();
        pending.push(done);
        self.longest
            .fetch_max(pending.len() as u64, Ordering::Relaxed);
        self.busy.store(true, Ordering::Relaxed);
        Ok(self.serial.fetch_add(1, Ordering::Relaxed) + 1)
    }

    fn stream(&self, _: Order, done: Completion) -> Result<(u64, Box<dyn Feed>), String> {
        if self.refuses.load(Ordering::Relaxed) {
            return Err("refused".into());
        }
        let mut pending = self.pending.lock().unwrap();
        pending.clear();
        pending.push(done);
        self.busy.store(true, Ordering::Relaxed);
        Ok((
            self.serial.fetch_add(1, Ordering::Relaxed) + 1,
            Box::new(Tap),
        ))
    }

    fn hush(&self, _: u64) {}

    fn interrupt(&self) {
        self.serial.fetch_add(1, Ordering::Relaxed);
    }

    fn generation(&self) -> u64 {
        self.serial.load(Ordering::Relaxed)
    }

    fn playing(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    fn quiet(&self) -> bool {
        !self.busy.load(Ordering::Relaxed)
    }

    fn healthy(&self) -> bool {
        !self.broken.load(Ordering::Relaxed)
    }
}

struct Tap;

impl Feed for Tap {
    fn push(&self, pcm: &[u8]) -> bool {
        assert!(!pcm.is_empty() && pcm.len().is_multiple_of(2));
        assert!(pcm.len() <= stream::HELD_BYTES);
        true
    }

    fn end(self: Box<Self>) {}
}

#[derive(Default)]
struct Wire {
    blocked: bool,
    requested: bool,
    sent: Vec<(u32, bool)>,
    audio: usize,
}

impl Outlet for Wire {
    fn writable(&self) -> io::Result<bool> {
        Ok(!self.blocked)
    }

    fn send(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
        assert!(payload.len() <= FRAME_BYTES + 8);
        if kind == RUN_REQUEST {
            self.requested = true;
        }
        if kind == AUDIO {
            assert!(self.requested);
            self.audio += 1;
        }
        self.sent.push((kind, payload.is_empty()));
        Ok(())
    }

    fn send_first(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
        assert!(is_stop(kind, payload));
        self.sent.push((kind, true));
        Ok(())
    }
}

fn check(voice: &Voice) {
    let inner = voice.guard();
    if inner.source.is_some() {
        assert!(inner.reserved());
    }
    if inner.mute() != Mute::Off || inner.owner.is_none() || voice.closing().is_some() {
        assert!(!inner.reserved());
        assert!(inner.source.is_none());
        assert!(inner.follow.armed.is_none());
    }
    assert!(inner.follow.chain <= follow_up::LIMIT);
    if inner.owner.is_none() {
        assert!(inner.phase == Phase::Idle);
        assert!(inner.waiting.is_none());
        assert!(!inner.responding);
        assert!(inner.speech.is_none());
        assert!(inner.stream.is_none());
        assert!(inner.held.is_none());
    }
    if let (Some(owner), Some(waiting)) = (&inner.owner, &inner.waiting) {
        assert_ne!(owner.id, waiting.client.id);
    }
    assert!(inner.sent <= MAX_FRAMES);
}

fn timing(source: &mut Source) -> Timing {
    let choices = source.u16();
    let choose = |bit: u32| {
        if choices >> bit & 1 == 0 {
            NEVER
        } else {
            Duration::ZERO
        }
    };
    Timing {
        frame: Duration::ZERO,
        response: choose(0),
        end: choose(1),
        retire: choose(1),
        drain: choose(2),
        lag: NEVER,
        probe: choose(3),
        answer: choose(4),
        claim: choose(5),
        silence: choose(6),
        run: choose(7),
        close: choose(8),
        signal: choose(9),
        fresh: choose(10),
        verdict: choose(11),
        hold: choose(12),
        early: choose(13),
        speech: choose(14),
        unreported: choose(15),
    }
}

fn event(source: &mut Source) -> Vec<u8> {
    let kind = match source.byte() {
        raw @ 0..=99 => u64::from(raw % 14),
        raw @ 100..=115 => u64::from(raw % 2) + stream::EVENT_STREAM_START,
        _ => source.number(),
    };
    let mut message = Message::default().uint(1, kind);
    let data = match source.byte() % 4 {
        0 => return message.into_bytes(),
        2 => Message::default()
            .string(1, "continue_conversation")
            .string(2, "1"),
        _ => Message::default()
            .string(1, source.pick(&["url", "text"]))
            .string(2, source.pick(&URLS)),
    };
    message = message.bytes(2, &data.into_bytes());
    message.into_bytes()
}

fn message(source: &mut Source) -> (u32, Vec<u8>) {
    let choice = source.byte();
    if choice >= 240 {
        let sound = vec![1; source.below(2 * stream::PIECE_BYTES)];
        return (AUDIO, Message::default().bytes(1, &sound).into_bytes());
    }
    match choice % 12 {
        0 | 1 => (
            SUBSCRIBE_REQUEST,
            Message::default().uint(1, 1).uint(2, 1).into_bytes(),
        ),
        2 => (
            SUBSCRIBE_REQUEST,
            Message::default()
                .uint(1, source.number())
                .uint(2, source.number())
                .into_bytes(),
        ),
        3 | 4 => (RUN_RESPONSE, Vec::new()),
        5 => (
            RUN_RESPONSE,
            Message::default()
                .uint(1, source.number())
                .uint(2, source.number())
                .into_bytes(),
        ),
        6 | 7 => (EVENT_RESPONSE, event(source)),
        8 => (PING_RESPONSE, Vec::new()),
        9 => (
            ANNOUNCE_REQUEST,
            Message::default()
                .string(1, source.pick(&URLS))
                .string(3, source.pick(&URLS))
                .bool(4, source.byte() == 1)
                .into_bytes(),
        ),
        10 => (CONFIGURATION_REQUEST, Vec::new()),
        _ => (
            source.pick(&[
                SUBSCRIBE_REQUEST,
                RUN_RESPONSE,
                EVENT_RESPONSE,
                PING_RESPONSE,
                ANNOUNCE_REQUEST,
                CONFIGURATION_REQUEST,
            ]),
            source.block().to_vec(),
        ),
    }
}

struct Seat<'a> {
    link: Link<'a>,
    wire: Wire,
}

impl<'a> Seat<'a> {
    fn new(voice: &'a Voice) -> Self {
        Self {
            link: voice.attach().expect("a socket pair"),
            wire: Wire::default(),
        }
    }

    fn step(&mut self, voice: &Voice) -> bool {
        let before = self.wire.audio;
        let open = {
            let inner = voice.guard();
            inner.owned_by(self.link.id)
                && inner.mute() == Mute::Off
                && inner.held.is_none()
                && voice.closing().is_none()
        };
        let result = voice.step(self.link.id, &mut self.wire);
        if !open {
            assert_eq!(self.wire.audio, before);
        }
        clear_wake(&self.link.wake);
        result.is_ok()
    }
}

struct Answer {
    tts: Tts,
    phase: Phase,
    unanswered: bool,
}

impl Answer {
    fn of(voice: &Voice) -> Self {
        let inner = voice.guard();
        Self {
            tts: inner.tts,
            phase: inner.phase,
            unanswered: inner.unanswered,
        }
    }
}

fn ordered(before: &Answer, after: &Answer, payload: &[u8]) {
    let kind = numbers(payload, [1]).map_or(0, |[kind]| kind);
    if after.tts != before.tts {
        let allowed = matches!(
            (kind, before.tts, after.tts),
            (7, Tts::Waiting, Tts::Started) | (8, Tts::Started, Tts::Ended)
        );
        assert!(allowed, "the spoken answer is out of order");
    }
    if before.unanswered && before.phase != Phase::Idle {
        assert!(
            after.unanswered && after.phase != Phase::Idle,
            "an event settled a run that was never answered"
        );
    }
}

pub fn machine(data: &[u8]) {
    let mut source = Source::new(data);
    let room = Arc::new(Room::default());
    let voice = Voice::with_timing(timing(&mut source));
    let mut muted = Mute::Unknown;
    if source.bool() {
        assert!(voice.set_speaker(Arc::clone(&room) as Arc<dyn Speaker>));
    }
    let mut seats = [Seat::new(&voice), Seat::new(&voice)];
    let mut press = voice.action_press();
    while !source.is_empty() {
        let action = source.byte();
        let index = usize::from(action >> 7);
        match action % 24 {
            0..=6 => {
                let (kind, payload) = message(&mut source);
                let before = Answer::of(&voice);
                let result = seats[index].link.receive(kind, &payload);
                if kind == EVENT_RESPONSE {
                    ordered(&before, &Answer::of(&voice), &payload);
                }
                match result {
                    Ok(Some((_, reply))) => assert!(reply.len() <= 8),
                    Ok(None) => {}
                    Err(_) => seats[index] = Seat::new(&voice),
                }
            }
            7..=11 => {
                if !seats[index].step(&voice) {
                    seats[index] = Seat::new(&voice);
                }
            }
            12 | 13 => {
                let frames = u32::from(source.byte() % 5);
                let ready = voice.guard().phase == Phase::Idle;
                if voice.start(frames).is_ok() {
                    assert!(ready && muted == Mute::Off && frames > 0);
                }
            }
            14 => voice.stop(),
            15 | 16 => {
                muted = source.pick(&[Mute::Off, Mute::Off, Mute::On, Mute::Unknown]);
                voice.set_mute(muted);
                if muted != Mute::Off {
                    assert!(voice.attention().is_none());
                }
            }
            17 => {
                let choice = source.byte();
                voice.set_ring(choice & 1 == 1);
                if choice & 2 == 2 {
                    let _ = voice.offer_follow_up();
                }
            }
            18 => {
                let run = voice.status().run;
                voice.confirm(run.wrapping_sub(u32::from(source.byte() % 2)), Instant::now());
            }
            19 => {
                if let Some(Attention { epoch, .. }) = voice.attention() {
                    voice.set_ring(source.bool());
                    let _ = voice.wake_with(epoch, "fuzz", None, || None);
                }
            }
            20 => press = voice.action_press(),
            21 => {
                let _ = voice.action_release(&press);
            }
            22 => {
                let choice = source.byte();
                room.broken.store(choice & 3 == 3, Ordering::Relaxed);
                room.refuses.store(choice & 12 == 12, Ordering::Relaxed);
                room.settle(match (choice & 16, choice & 1) {
                    (0, _) => End::Played,
                    (_, 0) => End::Broken,
                    _ => End::Unheard,
                });
                voice.stream_answers(choice & 128 != 0);
                seats[index].wire.blocked = choice & 96 == 96;
            }
            _ => match source.byte() {
                0..=7 => voice.close(),
                8..=127 => seats[index] = Seat::new(&voice),
                raw => {
                    let mute = source.pick(&[Mute::On, Mute::Off]);
                    if raw % 2 == 0 {
                        voice.set_switch(mute);
                    } else {
                        let _ = command(&voice, &source.text(&["start ", "stop", "mute ", "on"]));
                        muted = voice.guard().mute;
                    }
                }
            },
        }
        check(&voice);
    }
    drop(seats);
    assert!(!voice.status().subscribed);
    check(&voice);
}

pub fn messages(data: &[u8]) {
    let mut fields = 0;
    let whole = Fields::new(data).all(|field| {
        fields += 1;
        field.is_ok()
    });
    if let Ok((urls, _)) = announcement(data) {
        assert!(whole && urls.len() <= 2);
        assert!(urls.iter().all(|url| !url.is_empty() && url.len() < data.len()));
    } else {
        assert!(!whole);
    }
    if let Ok(url) = answer_url(data) {
        assert!(whole);
        assert!(url.is_none_or(|url| !url.is_empty() && url.len() < data.len()));
    }
    if let Ok(found) = numbers(data, [1, 2]) {
        assert!(whole);
        if fields == 0 {
            assert_eq!(found, [0, 0]);
        }
    }
    let voice = Voice::synthetic();
    let link = voice.attach().expect("a socket pair");
    for kind in 0..128 {
        let _ = link.receive(kind, data);
    }
}
