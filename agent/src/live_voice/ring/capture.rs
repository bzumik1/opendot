use crate::{
    ring_monitor::{CHECK, Monitor, Request},
    voice::{
        self, AudioSource, FRAME_BYTES, MAX_FRAMES, Mute, SUBSCRIBE_REQUEST, Supply, Timing, Voice,
    },
};
use opendot_peripherals::{health::STABLE, scene};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

#[derive(Default)]
struct Script {
    capture: Mutex<voice::Capture>,
    discarded: AtomicUsize,
}

impl Script {
    fn set(&self, capture: voice::Capture) {
        *self.capture.lock().unwrap() = capture;
    }

    fn discarded(&self) -> usize {
        self.discarded.load(Ordering::SeqCst)
    }
}

struct Scripted(Arc<Script>);

impl AudioSource for Scripted {
    fn read(&mut self, _: &mut [u8; FRAME_BYTES]) -> Supply {
        panic!("read without a client");
    }

    fn capture(&self) -> voice::Capture {
        *self.0.capture.lock().unwrap()
    }

    fn discard(&mut self) {
        self.0.discarded.fetch_add(1, Ordering::SeqCst);
    }
}

fn armed(f: impl FnOnce(&Voice, &mut Monitor, &Script)) {
    let script = Arc::new(Script::default());
    let source = Arc::clone(&script);
    let voice = Voice::with_source(
        Timing::default(),
        Box::new(move |_| Some(Box::new(Scripted(Arc::clone(&source))))),
    );
    let link = voice.attach().unwrap();
    link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
    voice.set_mute(Mute::Off);
    voice.set_switch(Mute::Off);
    voice.set_ring(false);
    let mut monitor = Monitor::default();
    let now = Instant::now();
    let mut at = now - STABLE;
    while at <= now {
        monitor.step(&voice, at, |request| {
            assert_eq!(request, Request::Probe);
            true
        });
        at += CHECK;
    }
    assert!(voice.status().ready);
    f(&voice, &mut monitor, &script);
}

fn lit(voice: &Voice, monitor: &mut Monitor, script: &Script) -> Instant {
    let now = Instant::now();
    monitor.step(voice, now, |request| {
        assert_eq!(request, Request::Show(scene::Voice::Ready));
        assert!(!voice.is_confirmed());
        assert_eq!(script.discarded(), 0);
        true
    });
    assert!(voice.is_confirmed());
    assert_eq!(script.discarded(), 1);
    now
}

#[test]
fn a_waiting_capture_is_neither_lit_nor_confirmed() {
    armed(|voice, monitor, script| {
        voice.start(MAX_FRAMES).unwrap();
        let status = voice.status();
        assert_eq!(status.phase, "starting");
        assert_eq!(status.capture, voice::Capture::Waiting);
        let now = Instant::now();
        for i in 0..4 {
            monitor.step(voice, now + CHECK * i, |_| panic!());
        }
        assert!(!voice.is_confirmed());
        assert_eq!(script.discarded(), 0);
        assert_eq!(voice.status().phase, "starting");
    });
}

#[test]
fn a_running_capture_lights_blue_and_the_first_confirmation_discards_once() {
    armed(|voice, monitor, script| {
        voice.start(MAX_FRAMES).unwrap();
        monitor.step(voice, Instant::now(), |_| panic!());
        script.set(voice::Capture::Running);
        voice.captured();
        assert_eq!(voice.status().capture, voice::Capture::Running);
        let now = lit(voice, monitor, script);
        monitor.step(voice, now + CHECK / 2, |_| panic!());
        for i in 1..=3 {
            monitor.step(voice, now + CHECK * i, |request| {
                assert_eq!(request, Request::Refresh);
                true
            });
        }
        assert!(voice.is_confirmed());
        assert_eq!(script.discarded(), 1);
    });
}

#[test]
fn an_over_capture_stays_blue_until_confirmed_then_turns_cyan() {
    armed(|voice, monitor, script| {
        script.set(voice::Capture::Over);
        voice.start(MAX_FRAMES).unwrap();
        assert_eq!(voice.status().capture, voice::Capture::Running);
        let now = lit(voice, monitor, script);
        assert_eq!(voice.status().capture, voice::Capture::Running);
        voice.captured();
        assert_eq!(voice.status().capture, voice::Capture::Over);
        let mut requests = Vec::new();
        for i in 1..=2 {
            monitor.step(voice, now + CHECK * i, |request| {
                requests.push(request);
                true
            });
        }
        assert_eq!(
            requests,
            [Request::Show(scene::Voice::Waiting), Request::Refresh]
        );
        assert_eq!(script.discarded(), 1);
    });
}

#[test]
fn a_lost_capture_releases_the_lit_ring() {
    armed(|voice, monitor, script| {
        script.set(voice::Capture::Running);
        voice.start(MAX_FRAMES).unwrap();
        let now = lit(voice, monitor, script);
        script.set(voice::Capture::Lost);
        voice.captured();
        let status = voice.status();
        assert_eq!(status.phase, "idle");
        assert_eq!(status.capture, voice::Capture::Waiting);
        let mut requests = Vec::new();
        monitor.step(voice, now, |request| {
            requests.push(request);
            true
        });
        assert_eq!(requests, [Request::Release]);
        monitor.step(voice, now + CHECK, |_| panic!());
        assert!(voice.status().ready);
        assert!(voice.listening().is_some());
    });
}

#[test]
fn a_capture_lost_during_the_blue_transfer_releases_without_confirming() {
    armed(|voice, monitor, script| {
        script.set(voice::Capture::Running);
        voice.start(MAX_FRAMES).unwrap();
        let mut requests = Vec::new();
        monitor.step(voice, Instant::now(), |request| {
            requests.push(request);
            if request == Request::Show(scene::Voice::Ready) {
                script.set(voice::Capture::Lost);
                voice.captured();
            }
            true
        });
        assert_eq!(
            requests,
            [Request::Show(scene::Voice::Ready), Request::Release]
        );
        assert!(!voice.is_confirmed());
        assert_eq!(script.discarded(), 0);
        assert_eq!(voice.status().phase, "idle");
    });
}

#[test]
fn nothing_is_confirmed_before_the_capture_runs() {
    armed(|voice, monitor, script| {
        voice.start(MAX_FRAMES).unwrap();
        let now = Instant::now();
        for i in 0..4 {
            monitor.step(voice, now + CHECK * i, |_| panic!());
        }
        script.set(voice::Capture::Lost);
        voice.captured();
        assert_eq!(voice.status().phase, "idle");
        monitor.step(voice, now + CHECK * 4, |_| panic!());
        assert!(!voice.is_confirmed());
        assert_eq!(script.discarded(), 0);
        script.set(voice::Capture::Running);
        voice.start(MAX_FRAMES).unwrap();
        assert!(!voice.is_confirmed());
        lit(voice, monitor, script);
    });
}

fn drive(voice: &Voice, monitor: &mut Monitor, at: Instant) -> Vec<Request> {
    let mut requests = Vec::new();
    monitor.step(voice, at, |request| {
        requests.push(request);
        true
    });
    requests
}

#[test]
fn a_scripted_waiting_running_over_lost_run_lights_and_clears_in_order() {
    armed(|voice, monitor, script| {
        voice.start(MAX_FRAMES).unwrap();
        let now = Instant::now();
        assert_eq!(voice.status().capture, voice::Capture::Waiting);
        assert_eq!(drive(voice, monitor, now), []);
        assert!(!voice.is_confirmed());
        script.set(voice::Capture::Running);
        voice.captured();
        assert_eq!(voice.status().capture, voice::Capture::Running);
        assert_eq!(
            drive(voice, monitor, now + CHECK),
            [Request::Show(scene::Voice::Ready)]
        );
        assert!(voice.is_confirmed());
        assert_eq!(script.discarded(), 1);
        script.set(voice::Capture::Over);
        voice.captured();
        assert_eq!(voice.status().capture, voice::Capture::Over);
        assert_eq!(
            drive(voice, monitor, now + CHECK * 2),
            [Request::Show(scene::Voice::Waiting)]
        );
        assert_eq!(drive(voice, monitor, now + CHECK * 3), [Request::Refresh]);
        script.set(voice::Capture::Lost);
        voice.captured();
        assert_eq!(voice.status().phase, "idle");
        assert_eq!(drive(voice, monitor, now + CHECK * 4), [Request::Release]);
        assert_eq!(drive(voice, monitor, now + CHECK * 5), []);
        assert_eq!(script.discarded(), 1);
        assert!(voice.status().ready);
        assert!(voice.listening().is_some());
    });
}
