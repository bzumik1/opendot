use super::*;
use micprobe::{
    frame::{Layout, UL9_CHANNELS, UL9_RATE},
    mute::Policy,
    mute_sensor::Status,
    timeline::TimedReading,
};
use std::sync::atomic::{AtomicU64, Ordering};
use voice_input::Clock;

#[allow(dead_code)]
#[path = "../../../../../voice-input/src/input.rs"]
mod input;
#[allow(dead_code)]
#[path = "../../../../../voice-input/src/tap.rs"]
mod tap;
use input::{Reason, State};
use tap::Tap;

#[allow(dead_code)]
mod adapter {
    mod voice_input {
        pub(super) use super::super::{
            input::{Reason, State},
            tap::{Capture, Read, Session, Tap},
        };
    }
    include!("../../../tap_voice.rs");
}

struct Period<'a> {
    core: input::Core,
    time: Arc<AtomicU64>,
    stop: Option<Box<dyn FnOnce() + 'a>>,
    parked: bool,
    level: MuteReading,
}

impl Capture for Period<'_> {
    fn idle(&mut self) -> Result<MuteReading, String> {
        Ok(MuteReading::Unmuted)
    }

    fn start(&mut self, mut current: impl FnMut() -> bool) -> Result<bool, String> {
        Ok(current())
    }

    fn next(&mut self) -> Result<super::State, String> {
        let mono_ns = self.time.fetch_add(20_000_000, Ordering::SeqCst) + 20_000_000;
        let stop = self.stop.take();
        let ending = stop.is_some();
        let state = self.core.process(
            &vec![vec![0x3000_0000; (UL9_RATE / 50) as usize]; UL9_CHANNELS],
            input::Captured {
                mono_ns,
                uncertainty_ns: 0,
            },
            |_| {},
            |pipeline, _, _| {
                pipeline.observe(TimedReading {
                    reading: self.level,
                    taken_ns: mono_ns,
                });
                if let Some(stop) = stop {
                    stop();
                }
                Ok((Status::Ok, Some(mono_ns)))
            },
        );
        if ending {
            assert_eq!(state, State::Rearming);
        }
        Ok(match state {
            State::Open => super::State::Open,
            State::Rearming => super::State::Rearming,
            State::Closed(Reason::Gate(reason)) => {
                super::State::Closed(super::Reason::Gate(reason))
            }
            _ => panic!("unexpected capture fault"),
        })
    }

    fn park(&mut self) -> Result<(), String> {
        assert!(!self.parked);
        self.parked = true;
        Ok(())
    }
}

#[test]
fn delayed_acceptance_and_vad_inside_a_real_tap_period() {
    run_period(None);
}

#[test]
fn mute_discards_queued_audio_during_a_supervised_command() {
    run_period(Some(MuteReading::Muted));
}

#[test]
fn unknown_discards_queued_audio_during_a_supervised_command() {
    run_period(Some(MuteReading::Unknown));
}

#[derive(Default)]
struct AfterCut {
    writable: bool,
    stops: usize,
}

impl Outlet for AfterCut {
    fn writable(&self) -> io::Result<bool> {
        Ok(self.writable)
    }

    fn send(&mut self, kind: u32, _: &[u8]) -> io::Result<()> {
        assert_ne!(kind, AUDIO);
        assert_ne!(kind, RUN_REQUEST);
        Ok(())
    }

    fn send_first(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
        assert_eq!(kind, RUN_REQUEST);
        assert!(payload.is_empty());
        self.stops += 1;
        Ok(())
    }
}

fn run_period(interrupt: Option<MuteReading>) {
    let time = Arc::new(AtomicU64::new(1_000_000_000));
    let clock = Arc::clone(&time);
    let (core, tap) = input::Core::new(
        Layout::ul9(Sku::Tlv320adc5140),
        0,
        Policy::synthetic(UL9_RATE),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    )
    .unwrap();
    let voice = adapter::voice(tap.clone());
    let link = voice.attach().unwrap();
    link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
    let (fd, peer) = pair();
    let mut channel = validate(&fd);
    let mut control = Controller {
        channel: Some(&mut channel),
        ..Default::default()
    };
    let mut input = Period {
        core,
        time,
        stop: None,
        parked: false,
        level: MuteReading::Unmuted,
    };
    let mut keys = VecDeque::new();
    for _ in 0..4 {
        control.tick(&voice, &mut input, &mut keys).unwrap();
    }
    thread::scope(|s| {
        s.spawn(|| {
            packet(&peer, b'A');
            send(&peer, b"R");
        });
        control
            .tick(&voice, &mut input, &mut VecDeque::from([Key::Tap]))
            .unwrap();
    });
    for _ in 0..100 {
        if control.active {
            break;
        }
        control.tick(&voice, &mut input, &mut keys).unwrap();
    }
    let mut wire = Wire::default();
    voice.step(link.id, &mut wire).unwrap();
    assert_eq!(wire.0, [RUN_REQUEST]);
    for _ in 0..100 {
        control.tick(&voice, &mut input, &mut keys).unwrap();
        voice.step(link.id, &mut wire).unwrap();
        assert!(!control.channel.as_ref().unwrap().ready);
    }
    assert_eq!(wire.0, [RUN_REQUEST]);
    assert_eq!(tap.dropped(), 0);
    link.receive(RUN_RESPONSE, &[]).unwrap();
    voice.step(link.id, &mut wire).unwrap();
    assert!(!wire.0.contains(&AUDIO));
    for _ in 0..50 {
        control.tick(&voice, &mut input, &mut keys).unwrap();
        voice.step(link.id, &mut wire).unwrap();
        if wire.0.contains(&AUDIO) {
            break;
        }
    }
    assert!(wire.0.contains(&AUDIO));
    packet(&peer, b'S');
    if let Some(level) = interrupt {
        for _ in 0..5 {
            control.tick(&voice, &mut input, &mut keys).unwrap();
        }
        assert!(voice.needs_audio());
        assert_eq!(tap.dropped(), 0);
        input.level = level;
        assert_eq!(
            control.tick(&voice, &mut input, &mut keys).unwrap_err(),
            "Action cancelled"
        );
        assert!(input.parked && !control.active && !control.finished);
        assert!(tap.start(320).is_none());
        assert!(tap.dropped() >= 5 * 320);
        assert!(!voice.needs_audio());
        voice.close();
        let mut after = AfterCut::default();
        voice.step(link.id, &mut after).unwrap();
        assert_eq!(after.stops, 1);
        assert!(!voice.is_done(link.id));
        after.writable = true;
        for _ in 0..5 {
            voice.step(link.id, &mut after).unwrap();
        }
        assert_eq!(after.stops, 1);
        assert!(voice.completed().is_err());
        return;
    }
    input.stop = Some(Box::new(|| {
        link.receive(EVENT_RESPONSE, &[8, 12]).unwrap();
    }));
    control.tick(&voice, &mut input, &mut keys).unwrap();
    assert!(input.parked && control.finishing && !control.finished);
    link.receive(EVENT_RESPONSE, &[8, 2]).unwrap();
    control.tick(&voice, &mut input, &mut keys).unwrap();
    assert!(control.finished);
}
