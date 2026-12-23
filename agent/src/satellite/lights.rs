use super::{Backoff, Latch, Pace, Reporter, Sink};
use crate::{
    hardware_ring::UNVERIFIED,
    ring_monitor::{MAX_TRANSFER, Monitor, RETRY, Request, timed},
    stop::Closing,
    voice::Voice,
};
use std::{
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub(crate) const DARK: Duration = Duration::from_millis(600);
const TICK: Duration = Duration::from_millis(20);
const FINISH: Duration = Duration::from_millis(400);
const MAX_RELEASE_WAIT: Duration = Duration::from_secs(1);

pub(crate) type Transfer = Box<dyn FnMut(Request) -> bool + Send>;

pub(crate) enum Refusal {
    Unverified,
    Failed(String),
}

pub(crate) trait Lights: Send {
    fn open(&mut self) -> Result<Transfer, Refusal>;
}

pub(crate) struct Halt {
    stop: AtomicBool,
    done: Latch,
}

impl Halt {
    pub(crate) fn request(&self, limit: Duration) -> bool {
        self.stop.store(true, Ordering::Release);
        self.done.wait_closed(Instant::now() + limit)
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

struct Open {
    send: Transfer,
    monitor: Monitor,
    since: Instant,
    noted: bool,
}

struct Lit {
    send: Transfer,
    due: Instant,
    wait: Duration,
}

enum Link {
    Closed(Instant),
    Open(Box<Open>),
    Off,
}

fn release(send: &mut Transfer) -> bool {
    catch_unwind(AssertUnwindSafe(|| timed(send, Request::Release))).unwrap_or(false)
}

pub(crate) struct Supervisor {
    lights: Box<dyn Lights>,
    voice: Arc<Voice>,
    backoff: Backoff,
    reporter: Reporter,
    link: Link,
    lit: Option<Lit>,
}

impl Supervisor {
    pub(crate) fn new(
        lights: Box<dyn Lights>,
        voice: Arc<Voice>,
        pace: Pace,
        sink: Sink,
        now: Instant,
    ) -> Self {
        Self {
            lights,
            voice,
            backoff: Backoff::new(pace),
            reporter: Reporter::new(sink, pace.repeat),
            link: Link::Closed(now),
            lit: None,
        }
    }

    pub(crate) fn step(&mut self, now: Instant) {
        if catch_unwind(AssertUnwindSafe(|| self.tick(now))).is_err() {
            self.fault(now, "the ring worker panicked");
        }
    }

    fn tick(&mut self, now: Instant) {
        if let Link::Closed(until) = self.link {
            self.darken(now);
            if now >= until {
                match self.lights.open() {
                    Ok(send) => {
                        self.lit = None;
                        self.link = Link::Open(Box::new(Open {
                            send,
                            monitor: Monitor::extended(),
                            since: now,
                            noted: false,
                        }));
                    }
                    Err(Refusal::Unverified) if self.lit.is_none() => {
                        self.link = Link::Off;
                        self.voice.clear_ring();
                        self.reporter.note(&format!("ring: off, {UNVERIFIED}"));
                    }
                    Err(Refusal::Unverified) => self.fault(now, UNVERIFIED),
                    Err(Refusal::Failed(why)) => self.fault(now, &why),
                }
            }
            return;
        }
        let Link::Open(open) = &mut self.link else {
            return;
        };
        let mut failed = false;
        let Open { send, monitor, .. } = &mut **open;
        monitor.step(&self.voice, now, |request| {
            let start = Instant::now();
            let sent = send(request);
            failed |= !sent || start.elapsed() >= MAX_TRANSFER;
            sent
        });
        let announce = !failed && !open.noted && self.voice.status().ready;
        open.noted |= announce;
        if failed {
            self.fault(now, "a transfer failed");
        } else if announce {
            self.reporter.note("ring: on");
        }
    }

    fn darken(&mut self, now: Instant) {
        if let Some(lit) = &mut self.lit
            && now >= lit.due
        {
            if release(&mut lit.send) {
                self.lit = None;
            } else {
                lit.due = now + lit.wait;
                lit.wait = (lit.wait * 2).min(MAX_RELEASE_WAIT);
            }
        }
    }

    fn fault(&mut self, now: Instant, why: &str) {
        self.voice.set_ring(false);
        let healthy = match mem::replace(&mut self.link, Link::Closed(now)) {
            Link::Open(open) => {
                self.lit = Some(Lit {
                    send: open.send,
                    due: now,
                    wait: RETRY,
                });
                now.saturating_duration_since(open.since)
            }
            Link::Closed(_) | Link::Off => Duration::ZERO,
        };
        let wait = self.backoff.delay(healthy);
        self.link = Link::Closed(now + wait);
        self.reporter
            .failure(&format!("ring: {why}; Assist suspended, trying again"), now);
    }

    pub(crate) fn finish(&mut self, limit: Duration) -> bool {
        if matches!(self.link, Link::Off) {
            return true;
        }
        self.voice.set_ring(false);
        let lit = match mem::replace(&mut self.link, Link::Closed(Instant::now())) {
            Link::Open(open) => Some(open.send),
            _ => self.lit.take().map(|lit| lit.send),
        };
        let until = Instant::now() + limit;
        lit.is_none_or(|mut send| {
            loop {
                if release(&mut send) {
                    return true;
                }
                if Instant::now() + TICK >= until {
                    return false;
                }
                thread::sleep(TICK);
            }
        })
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if !matches!(self.link, Link::Off) {
            self.voice.set_ring(false);
        }
    }
}

struct Finished {
    latch: Arc<Latch>,
    halt: Arc<Halt>,
    clean: bool,
}

impl Drop for Finished {
    fn drop(&mut self) {
        self.halt.done.finish(self.clean);
        self.latch.finish(self.clean);
    }
}

pub(crate) struct Fitted {
    lights: Box<dyn Lights>,
    halt: Arc<Halt>,
}

impl Fitted {
    pub(crate) fn new(lights: Box<dyn Lights>) -> Self {
        Self {
            lights,
            halt: Arc::new(Halt {
                stop: AtomicBool::new(false),
                done: Latch::new(),
            }),
        }
    }

    pub(crate) fn halt(&self) -> Arc<Halt> {
        Arc::clone(&self.halt)
    }

    pub(crate) fn launch(
        self,
        voice: Arc<Voice>,
        latch: Arc<Latch>,
        pace: Pace,
        sink: Sink,
    ) -> Result<(), String> {
        let halt = self.halt;
        let mut supervisor =
            Supervisor::new(self.lights, Arc::clone(&voice), pace, sink, Instant::now());
        thread::Builder::new()
            .name("ring".into())
            .spawn(move || {
                let mut done = Finished {
                    latch,
                    halt: Arc::clone(&halt),
                    clean: false,
                };
                while voice.closing().is_none() && !halt.stopped() {
                    supervisor.step(Instant::now());
                    thread::sleep(TICK);
                }
                done.clean = supervisor.finish(FINISH);
            })
            .map(drop)
            .map_err(|e| format!("cannot start the ring thread: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        satellite::Sink,
        voice::{
            AudioSource, Capture, FRAME_BYTES, MAX_FRAMES, Mute, SUBSCRIBE_REQUEST, Supply, Timing,
        },
    };
    use opendot_peripherals::{health::STABLE, scene};
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    const STEP: Duration = Duration::from_millis(100);

    #[derive(Default)]
    struct Script {
        requests: Mutex<Vec<Request>>,
        capture: Mutex<Capture>,
        fail: AtomicBool,
        failing: AtomicUsize,
        panic: AtomicBool,
        refuse: AtomicBool,
        unverified: AtomicBool,
        opens: AtomicUsize,
    }

    impl Script {
        fn last(&self) -> Option<Request> {
            self.requests.lock().unwrap().last().copied()
        }

        fn shown(&self) -> Vec<scene::Voice> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter_map(|r| match r {
                    Request::Show(scene) => Some(*scene),
                    _ => None,
                })
                .collect()
        }

        fn clear(&self) {
            self.requests.lock().unwrap().clear();
        }
    }

    struct Scripted(Arc<Script>);

    impl Lights for Scripted {
        fn open(&mut self) -> Result<Transfer, Refusal> {
            self.0.opens.fetch_add(1, Ordering::SeqCst);
            if self.0.refuse.load(Ordering::SeqCst) {
                return Err(Refusal::Failed("the ring is busy".into()));
            }
            if self.0.unverified.load(Ordering::SeqCst) {
                return Err(Refusal::Unverified);
            }
            let script = Arc::clone(&self.0);
            Ok(Box::new(move |request| {
                assert!(!script.panic.load(Ordering::SeqCst), "scripted");
                script.requests.lock().unwrap().push(request);
                let failing = script.failing.load(Ordering::SeqCst);
                script
                    .failing
                    .store(failing.saturating_sub(1), Ordering::SeqCst);
                failing == 0 && !script.fail.load(Ordering::SeqCst)
            }))
        }
    }

    struct Feed(Arc<Script>);

    impl AudioSource for Feed {
        fn read(&mut self, _: &mut [u8; FRAME_BYTES]) -> Supply {
            panic!("read without a client");
        }

        fn capture(&self) -> Capture {
            *self.0.capture.lock().unwrap()
        }

        fn discard(&mut self) {}
    }

    struct Rig {
        voice: Arc<Voice>,
        script: Arc<Script>,
        lines: Arc<Mutex<Vec<String>>>,
        supervisor: Supervisor,
        at: Instant,
    }

    impl Rig {
        fn run_for(&mut self, span: Duration) {
            let end = self.at + span;
            while self.at <= end {
                self.supervisor.step(self.at);
                self.at += STEP;
            }
        }

        fn verified(&mut self) {
            self.run_for(STABLE + Duration::from_millis(400));
            assert!(self.voice.status().ready);
            assert!(self.voice.listening().is_some());
        }

        fn begin(&mut self, capture: Capture) {
            self.voice.start(MAX_FRAMES).unwrap();
            self.capture(capture);
        }

        fn capture(&mut self, capture: Capture) {
            *self.script.capture.lock().unwrap() = capture;
            self.voice.captured();
            self.run_for(Duration::from_millis(300));
        }

        fn lines(&self) -> Vec<String> {
            self.lines.lock().unwrap().clone()
        }
    }

    fn rig(f: impl FnOnce(&mut Rig)) {
        let script = Arc::new(Script::default());
        let source = Arc::clone(&script);
        let voice = Arc::new(Voice::with_source(
            Timing::default(),
            Box::new(move |_| Some(Box::new(Feed(Arc::clone(&source))))),
        ));
        let link = voice.attach().unwrap();
        link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
        voice.set_mute(Mute::Off);
        voice.set_switch(Mute::Off);
        voice.set_ring(false);
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&lines);
        let sink: Sink = Arc::new(move |text| seen.lock().unwrap().push(text.to_string()));
        let pace = Pace::default();
        let at = Instant::now();
        let supervisor = Supervisor::new(
            Box::new(Scripted(Arc::clone(&script))),
            Arc::clone(&voice),
            pace,
            sink,
            at,
        );
        let mut rig = Rig {
            voice: Arc::clone(&voice),
            script,
            lines,
            supervisor,
            at,
        };
        f(&mut rig);
    }

    fn timed(rig: &Rig) -> Arc<crate::timers::Timers> {
        let (timers, _) = crate::timers::tests::service(crate::timers::RING_LIMIT);
        assert!(rig.voice.set_timers(Arc::clone(&timers)));
        timers
    }

    fn timer_event(timers: &crate::timers::Timers, kind: u64, id: &str, left: u64) {
        let payload = crate::timers::tests::message(kind, id, "", left, left, kind < 2);
        timers.receive(crate::timers::decode(&payload).unwrap().unwrap());
    }

    fn ringing(scene: Option<&scene::Voice>) -> bool {
        matches!(scene, Some(scene::Voice::Ringing(_)))
    }

    #[test]
    fn a_countdown_and_a_ringing_timer_light_the_verified_ring() {
        rig(|rig| {
            let timers = timed(rig);
            timer_event(&timers, 0, "a", 600);
            rig.verified();
            rig.script.clear();
            rig.run_for(Duration::from_secs(1));
            let shown = rig.script.shown();
            assert!(shown.iter().all(|s| *s == scene::Voice::Countdown(12)));
            timer_event(&timers, 3, "b", 0);
            rig.run_for(STEP);
            assert!(ringing(rig.script.shown().last()));
            assert!(rig.voice.status().ready);
            timers.dismiss(crate::timers::Dismissal::Console);
            rig.run_for(STEP);
            assert_eq!(
                rig.script.shown().last(),
                Some(&scene::Voice::Countdown(12))
            );
            timer_event(&timers, 2, "a", 0);
            rig.script.clear();
            rig.run_for(Duration::from_millis(300));
            assert!(rig.script.shown().is_empty());
            assert!(rig.script.last().is_some());
            assert!(rig.voice.status().ready);
        });
    }

    #[test]
    fn listening_covers_a_ringing_timer_and_the_mute_ends_it() {
        rig(|rig| {
            let timers = timed(rig);
            timer_event(&timers, 3, "a", 0);
            rig.verified();
            rig.run_for(STEP);
            assert!(ringing(rig.script.shown().last()));
            rig.begin(Capture::Running);
            rig.script.clear();
            rig.run_for(Duration::from_secs(1));
            assert!(!rig.script.shown().iter().any(|s| ringing(Some(s))));
            assert_eq!(rig.voice.status().phase, "starting");
            rig.voice.set_mute(Mute::On);
            rig.script.clear();
            rig.run_for(Duration::from_secs(1));
            assert!(rig.script.shown().is_empty());
        });
    }

    #[test]
    fn a_configured_ring_that_is_not_verified_or_failed_blocks_listening() {
        rig(|rig| {
            assert!(rig.voice.listening().is_none());
            rig.run_for(Duration::from_secs(1));
            assert!(rig.voice.listening().is_none());
            rig.verified();
            rig.script.fail.store(true, Ordering::SeqCst);
            rig.begin(Capture::Running);
            rig.voice.stop();
            rig.run_for(Duration::from_millis(400));
            assert!(rig.voice.listening().is_none());
            assert!(!rig.voice.status().ready);
        });
    }

    #[test]
    fn scenes_follow_the_run_and_the_priority_order() {
        rig(|rig| {
            rig.verified();
            rig.begin(Capture::Running);
            assert_eq!(rig.script.shown(), [scene::Voice::Ready]);
            rig.capture(Capture::Over);
            assert_eq!(
                rig.script.shown(),
                [scene::Voice::Ready, scene::Voice::Waiting]
            );
            rig.voice.stop();
            rig.voice.set_responding(true);
            rig.script.clear();
            rig.run_for(Duration::from_millis(300));
            assert_eq!(rig.script.shown(), [scene::Voice::Speaking]);
            rig.begin(Capture::Running);
            assert_eq!(
                rig.script.shown(),
                [scene::Voice::Speaking, scene::Voice::Ready]
            );
            rig.script.clear();
            rig.voice.fail_run();
            rig.run_for(Duration::from_millis(300));
            assert_eq!(rig.script.shown(), [scene::Voice::Error]);
            rig.script.clear();
            rig.run_for(ERROR_SCENE_SPAN);
            assert_eq!(
                rig.script.last(),
                Some(Request::Show(scene::Voice::Speaking))
            );
        });
    }

    const ERROR_SCENE_SPAN: Duration = Duration::from_millis(2300);

    #[test]
    fn an_error_scene_does_not_block_a_new_run() {
        rig(|rig| {
            rig.verified();
            rig.begin(Capture::Running);
            rig.voice.fail_run();
            rig.run_for(Duration::from_millis(300));
            assert_eq!(rig.script.last(), Some(Request::Show(scene::Voice::Error)));
            assert!(rig.voice.listening().is_some());
            rig.begin(Capture::Running);
            assert_eq!(rig.script.shown().last(), Some(&scene::Voice::Ready));
        });
    }

    #[test]
    fn a_cancelled_run_is_no_error() {
        rig(|rig| {
            rig.verified();
            rig.begin(Capture::Running);
            rig.voice.stop();
            rig.run_for(Duration::from_millis(500));
            assert_eq!(rig.script.shown(), [scene::Voice::Ready]);
            assert_eq!(rig.script.last(), Some(Request::Release));
        });
    }

    #[test]
    fn mute_during_each_scene_releases_at_once() {
        for scene_name in ["listening", "thinking", "speaking", "error"] {
            rig(|rig| {
                rig.verified();
                match scene_name {
                    "listening" => rig.begin(Capture::Running),
                    "thinking" => rig.begin(Capture::Over),
                    "speaking" => {
                        rig.voice.set_responding(true);
                        rig.run_for(Duration::from_millis(300));
                    }
                    _ => {
                        rig.begin(Capture::Running);
                        rig.voice.fail_run();
                        rig.run_for(Duration::from_millis(300));
                    }
                }
                assert!(
                    !matches!(
                        rig.script.last(),
                        None | Some(Request::Release | Request::Probe)
                    ),
                    "{scene_name}"
                );
                rig.voice.set_switch(Mute::On);
                rig.supervisor.step(rig.at);
                assert_eq!(rig.script.last(), Some(Request::Release), "{scene_name}");
                rig.script.clear();
                rig.run_for(Duration::from_secs(3));
                assert!(rig.script.shown().is_empty(), "{scene_name}");
                assert!(rig.voice.listening().is_none());
            });
        }
    }

    #[test]
    fn a_fault_suspends_assist_is_logged_once_and_retried_with_backoff() {
        rig(|rig| {
            rig.verified();
            rig.script.refuse.store(true, Ordering::SeqCst);
            rig.script.fail.store(true, Ordering::SeqCst);
            rig.begin(Capture::Running);
            assert!(rig.voice.listening().is_none());
            assert!(!rig.voice.status().ready);
            assert!(rig.voice.closing().is_none());
            let mut opened = Vec::new();
            let mut seen = rig.script.opens.load(Ordering::SeqCst);
            let origin = rig.at;
            while rig.at < origin + Duration::from_secs(200) {
                rig.supervisor.step(rig.at);
                let now = rig.script.opens.load(Ordering::SeqCst);
                if now != seen {
                    opened.push(rig.at);
                    seen = now;
                }
                rig.at += STEP;
            }
            let gaps: Vec<u64> = opened
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).as_secs())
                .collect();
            assert_eq!(gaps[..4], [2, 4, 8, 16], "{gaps:?}");
            assert!(gaps.iter().all(|gap| *gap <= 60), "{gaps:?}");
            assert!(gaps.len() < 12);
            let lines: Vec<String> = rig
                .lines()
                .into_iter()
                .filter(|line| line.contains("Assist suspended"))
                .collect();
            assert!(!lines.is_empty());
            let mut unique = lines.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(lines.len(), unique.len(), "{lines:?}");
            rig.script.refuse.store(false, Ordering::SeqCst);
            rig.script.fail.store(false, Ordering::SeqCst);
            rig.run_for(Duration::from_secs(70));
            rig.run_for(STABLE + Duration::from_millis(400));
            assert!(rig.voice.listening().is_some());
            assert!(rig.voice.closing().is_none());
        });
    }

    #[test]
    fn a_ring_left_lit_by_a_fault_is_released_until_it_is_dark() {
        rig(|rig| {
            rig.verified();
            rig.begin(Capture::Running);
            rig.script.refuse.store(true, Ordering::SeqCst);
            rig.script.fail.store(true, Ordering::SeqCst);
            rig.voice.stop();
            rig.run_for(Duration::from_millis(100));
            rig.script.clear();
            rig.run_for(Duration::from_secs(10));
            let tries = rig.script.requests.lock().unwrap().clone();
            assert!((10..=15).contains(&tries.len()), "{tries:?}");
            assert!(tries.iter().all(|r| *r == Request::Release));
            assert!(rig.voice.listening().is_none());
            rig.script.fail.store(false, Ordering::SeqCst);
            rig.run_for(Duration::from_millis(1100));
            rig.script.clear();
            rig.run_for(Duration::from_secs(5));
            assert!(rig.script.requests.lock().unwrap().is_empty());
            rig.script.refuse.store(false, Ordering::SeqCst);
            rig.run_for(Duration::from_secs(70));
            assert!(rig.voice.listening().is_some());
        });
    }

    #[test]
    fn a_stop_after_a_fault_is_clean_only_when_the_ring_went_dark() {
        for fail in [false, true] {
            rig(|rig| {
                rig.verified();
                rig.script.refuse.store(true, Ordering::SeqCst);
                rig.script.fail.store(true, Ordering::SeqCst);
                rig.begin(Capture::Running);
                rig.script.clear();
                rig.script.fail.store(fail, Ordering::SeqCst);
                rig.voice.close();
                assert_eq!(rig.supervisor.finish(Duration::ZERO), !fail);
                assert_eq!(rig.script.last(), Some(Request::Release));
            });
        }
    }

    #[test]
    fn a_stop_retries_a_failed_release_within_its_limit() {
        for (failing, clean) in [(3, true), (usize::MAX, false)] {
            rig(|rig| {
                rig.verified();
                rig.begin(Capture::Running);
                rig.script.clear();
                rig.script.failing.store(failing, Ordering::SeqCst);
                rig.voice.close();
                let start = Instant::now();
                assert_eq!(rig.supervisor.finish(FINISH), clean);
                assert!(start.elapsed() < DARK);
                let tries = rig.script.requests.lock().unwrap().clone();
                assert!(tries.len() > 3);
                assert!(tries.iter().all(|r| *r == Request::Release));
            });
        }
    }

    #[test]
    fn a_chip_found_late_and_not_approved_stops_gating_assist() {
        rig(|rig| {
            rig.script.refuse.store(true, Ordering::SeqCst);
            rig.run_for(Duration::from_millis(500));
            assert!(rig.voice.listening().is_none());
            rig.script.refuse.store(false, Ordering::SeqCst);
            rig.script.unverified.store(true, Ordering::SeqCst);
            rig.run_for(Duration::from_secs(5));
            assert!(rig.voice.listening().is_some());
            let opens = rig.script.opens.load(Ordering::SeqCst);
            rig.run_for(Duration::from_secs(70));
            assert_eq!(rig.script.opens.load(Ordering::SeqCst), opens);
            assert_eq!(
                rig.lines()
                    .iter()
                    .filter(|line| *line == "ring: off, unverified LED current limit")
                    .count(),
                1
            );
            assert!(rig.script.requests.lock().unwrap().is_empty());
            assert!(rig.supervisor.finish(Duration::ZERO));
        });
    }

    #[test]
    fn a_panic_in_the_transfer_suspends_assist_and_the_worker_recovers() {
        rig(|rig| {
            rig.verified();
            rig.script.panic.store(true, Ordering::SeqCst);
            rig.begin(Capture::Running);
            assert!(rig.voice.listening().is_none());
            assert!(!rig.voice.status().ready);
            assert!(
                rig.lines()
                    .iter()
                    .any(|line| line.contains("the ring worker panicked"))
            );
            rig.script.panic.store(false, Ordering::SeqCst);
            rig.run_for(Duration::from_secs(2));
            rig.run_for(STABLE + Duration::from_millis(400));
            assert!(rig.voice.listening().is_some());
        });
    }

    #[test]
    fn losing_the_supervisor_leaves_no_listening_voice() {
        let script = Arc::new(Script::default());
        let voice = Arc::new(Voice::synthetic());
        let link = voice.attach().unwrap();
        link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
        voice.set_mute(Mute::Off);
        voice.set_switch(Mute::Off);
        voice.set_ring(true);
        assert!(voice.listening().is_some());
        let sink: Sink = Arc::new(|_| {});
        let supervisor = Supervisor::new(
            Box::new(Scripted(script)),
            Arc::clone(&voice),
            Pace::default(),
            sink,
            Instant::now(),
        );
        drop(supervisor);
        assert!(voice.listening().is_none());
    }

    #[test]
    fn a_clean_stop_releases_the_ring_dark_and_a_failed_release_is_not_clean() {
        for fail in [false, true] {
            rig(|rig| {
                rig.verified();
                rig.begin(Capture::Running);
                rig.script.fail.store(fail, Ordering::SeqCst);
                rig.voice.close();
                assert_eq!(rig.supervisor.finish(Duration::ZERO), !fail);
                assert_eq!(rig.script.last(), Some(Request::Release));
                assert!(rig.voice.listening().is_none());
            });
        }
    }

    #[test]
    fn the_worker_thread_releases_before_the_latch_opens_and_halt_ends_it() {
        for halted in [false, true] {
            let script = Arc::new(Script::default());
            let voice = Arc::new(Voice::synthetic());
            voice.set_ring(false);
            let latch = Arc::new(Latch::new());
            latch.add_party();
            let fitted = Fitted::new(Box::new(Scripted(Arc::clone(&script))));
            let halt = fitted.halt();
            let sink: Sink = Arc::new(|_| {});
            fitted
                .launch(
                    Arc::clone(&voice),
                    Arc::clone(&latch),
                    Pace::default(),
                    sink,
                )
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while script.opens.load(Ordering::SeqCst) == 0 {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
            if halted {
                assert!(halt.request(Duration::from_secs(3)));
            } else {
                voice.close();
            }
            let start = Instant::now();
            latch.finish(true);
            assert!(latch.wait_closed(start + Duration::from_secs(3)));
            assert_eq!(script.last(), Some(Request::Release));
            assert!(start.elapsed() < Duration::from_secs(3));
        }
    }

    #[test]
    fn without_a_configured_ring_assist_is_available_and_the_lights_stay_closed() {
        let script = Arc::new(Script::default());
        let voice = Arc::new(Voice::synthetic());
        let link = voice.attach().unwrap();
        link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
        voice.set_mute(Mute::Off);
        voice.set_switch(Mute::Off);
        assert!(voice.listening().is_some());
        assert_eq!(script.opens.load(Ordering::SeqCst), 0);
        assert!(script.requests.lock().unwrap().is_empty());
    }
}
