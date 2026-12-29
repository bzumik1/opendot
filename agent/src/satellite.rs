#[cfg(all(feature = "satellite-ring", opendot_ul9))]
pub(crate) mod lights;
#[cfg(all(feature = "satellite", opendot_ul9))]
pub(crate) mod ul9;

use crate::{
    keys::{self, Keys},
    stop::Closing,
    stop_word,
    tap_voice::{self, TapSource},
    voice::{FRAME_SAMPLES, Mute, Timing as VoiceTiming, Voice},
    wake::Listener,
};
use micprobe::{mute::Closed, mute_sensor::Status};
use opendot_peripherals::{improv::buttons::Decision, scene::Mute as Switch};
use std::{
    io,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use voice_input::{Clock, Reason, State, Tap};
use wake_word::Detector;

pub(crate) type Slot = Arc<Mutex<Option<Tap>>>;
pub(crate) type Exit = Arc<dyn Fn(i32) + Send + Sync>;
pub(crate) type Sink = Arc<dyn Fn(&str) + Send + Sync>;

pub(crate) trait Input {
    fn period(&mut self, hear: &mut dyn FnMut(&[f32], u64)) -> Result<State, String>;
    fn suspended(&self) -> bool;
    fn close(self: Box<Self>) -> Result<(), String>;
}

pub(crate) struct Opened {
    pub input: Box<dyn Input>,
    pub tap: Tap,
    pub keys: Box<dyn Keys + Send>,
    pub clock: Clock,
}

pub(crate) trait Microphone: Send {
    fn open(&mut self) -> Result<Opened, String>;
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Pace {
    pub initial: Duration,
    pub max: Duration,
    pub healthy: Duration,
    pub tick: Duration,
    pub join: Duration,
    pub repeat: Duration,
    pub warmup: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(60),
            healthy: Duration::from_secs(60),
            tick: Duration::from_millis(100),
            join: Duration::from_millis(3500),
            repeat: Duration::from_secs(3600),
            warmup: Duration::from_secs(2),
        }
    }
}

pub(crate) fn process_exit() -> Exit {
    Arc::new(|code| unsafe { libc::_exit(code) })
}

pub(crate) fn stderr() -> Sink {
    Arc::new(|text| eprintln!("{text}"))
}

pub(crate) fn voice(slot: &Slot) -> Voice {
    let slot = Arc::clone(slot);
    Voice::with_source(
        VoiceTiming::default(),
        Box::new(move |frames| {
            let held = slot.lock().ok()?;
            let session = held.as_ref()?.start(frames as usize * FRAME_SAMPLES)?;
            Some(Box::new(TapSource(session)))
        }),
    )
}

pub(crate) struct Backoff {
    pace: Pace,
    next: Duration,
}

impl Backoff {
    pub(crate) fn new(pace: Pace) -> Self {
        Self {
            pace,
            next: pace.initial,
        }
    }

    pub(crate) fn delay(&mut self, healthy: Duration) -> Duration {
        if healthy >= self.pace.healthy {
            self.next = self.pace.initial;
        }
        let now = self.next;
        self.next = (now * 2).min(self.pace.max);
        now
    }
}

pub(crate) struct Reporter {
    sink: Sink,
    repeat: Duration,
    failure: Option<(String, Instant)>,
    noted: Option<String>,
}

impl Reporter {
    pub(crate) fn new(sink: Sink, repeat: Duration) -> Self {
        Self {
            sink,
            repeat,
            failure: None,
            noted: None,
        }
    }

    pub(crate) fn failure(&mut self, text: &str, now: Instant) {
        self.noted = None;
        if let Some((last, at)) = &self.failure
            && last == text
            && now.saturating_duration_since(*at) < self.repeat
        {
            return;
        }
        (self.sink)(text);
        self.failure = Some((text.to_string(), now));
    }

    pub(crate) fn note(&mut self, text: &str) {
        self.failure = None;
        if self.noted.as_deref() != Some(text) {
            (self.sink)(text);
            self.noted = Some(text.to_string());
        }
    }
}

pub(crate) struct Latch {
    state: Mutex<Parties>,
    signal: Condvar,
}

struct Parties {
    left: usize,
    clean: bool,
}

impl Latch {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(Parties {
                left: 1,
                clean: true,
            }),
            signal: Condvar::new(),
        }
    }

    #[cfg(all(feature = "satellite-ring", opendot_ul9))]
    fn add_party(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).left += 1;
    }

    fn finish(&self, clean: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.left = state.left.saturating_sub(1);
        state.clean &= clean;
        drop(state);
        self.signal.notify_all();
    }
}

impl Closing for Latch {
    fn close(&self) {}

    fn wait_closed(&self, deadline: Instant) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.left > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .signal
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        state.clean
    }
}

struct Guard {
    voice: Arc<Voice>,
    exit: Exit,
    sink: Sink,
    armed: bool,
    #[cfg(all(feature = "satellite-ring", opendot_ul9))]
    dark: Option<Arc<lights::Halt>>,
}

impl Guard {
    fn fail(&self, why: &str) {
        self.voice.set_mute(Mute::Unknown);
        self.voice.set_switch(Mute::Unknown);
        #[cfg(all(feature = "satellite-ring", opendot_ul9))]
        if let Some(dark) = &self.dark {
            dark.request(lights::DARK);
        }
        (self.sink)(&format!("microphone: {why}; the service exits"));
        (self.exit)(1);
    }

    fn die(&mut self, why: &str) {
        self.armed = false;
        self.fail(why);
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.armed {
            self.fail("the capture thread failed");
        }
    }
}

struct Stoppable {
    keys: Box<dyn Keys + Send>,
    stop: Arc<AtomicBool>,
}

impl Keys for Stoppable {
    fn next(&mut self) -> io::Result<(Decision, bool, Switch)> {
        if self.stop.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.keys.next()
    }

    fn window(&mut self, voice: &Voice) -> io::Result<()> {
        self.keys.window(voice)
    }
}

struct Unknown(Arc<Voice>);

impl Drop for Unknown {
    fn drop(&mut self) {
        self.0.set_switch(Mute::Unknown);
    }
}

struct Worker {
    stop: Arc<AtomicBool>,
    ended: Receiver<()>,
    handle: JoinHandle<io::Result<()>>,
}

impl Worker {
    fn start(keys: Box<dyn Keys + Send>, voice: Arc<Voice>) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (done, ended) = channel::<()>();
        let panel = Stoppable {
            keys,
            stop: Arc::clone(&stop),
        };
        let handle = thread::Builder::new()
            .name("buttons".into())
            .spawn(move || {
                let _done = done;
                let guard = Unknown(voice);
                keys::run(panel, &guard.0)
            })
            .map_err(|e| format!("cannot start the button worker: {e}"))?;
        Ok(Self {
            stop,
            ended,
            handle,
        })
    }

    fn ended(&self) -> bool {
        !matches!(self.ended.try_recv(), Err(TryRecvError::Empty))
    }

    fn stop(self, limit: Duration) -> Result<io::Result<()>, String> {
        self.stop.store(true, Ordering::Release);
        match self.ended.recv_timeout(limit) {
            Err(RecvTimeoutError::Timeout) => Err("the button worker did not stop in time".into()),
            _ => self
                .handle
                .join()
                .map_err(|_| "the button worker panicked".into()),
        }
    }
}

struct Ears<'a> {
    wake: &'a mut Option<Listener>,
    stop: Option<(&'a mut stop_word::Listener, Tap)>,
}

struct Context {
    mic: Box<dyn Microphone>,
    detector: Option<Detector>,
    stop: Option<stop_word::Listener>,
    voice: Arc<Voice>,
    slot: Slot,
    latch: Arc<Latch>,
    pace: Pace,
    reporter: Reporter,
    guard: Guard,
}

enum Ended {
    Stopped,
    Failed { reason: String, healthy: Duration },
    Fatal(String),
}

fn nap(voice: &Voice, total: Duration, tick: Duration) {
    let until = Instant::now() + total;
    while voice.closing().is_none() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        thread::sleep(left.min(tick));
    }
}

const MUTED: &str = "microphone: muted";
const CUT: &str = "microphone: closed after a suspected cut; mute and unmute to open it again";
const BUTTONS_ENDED: &str = "the button service ended";

fn paused(state: State) -> Option<&'static str> {
    match state {
        State::Closed(Reason::Gate(Closed::Muted)) => Some(MUTED),
        State::Closed(Reason::Gate(Closed::SuspectCut)) => Some(CUT),
        _ => None,
    }
}

fn steady(state: State) -> bool {
    matches!(
        state,
        State::Open
            | State::Rearming
            | State::Closed(Reason::Gate(Closed::Settling | Closed::RateUnqualified))
    )
}

fn serve(
    voice: &Voice,
    input: &mut dyn Input,
    ears: &mut Ears,
    worker: &Worker,
    timing: (&Clock, Duration),
    reporter: &mut Reporter,
    healthy: &mut Option<Instant>,
) -> Result<(), String> {
    let (clock, warmup) = timing;
    let mut last = State::Closed(Reason::Gate(Closed::NoReading));
    let mut begun = Instant::now();
    let mut settled = false;
    let mut doubted: Option<Instant> = None;
    while voice.closing().is_none() {
        if worker.ended() {
            return Err(BUTTONS_ENDED.into());
        }
        let mut bad_clock = false;
        let state = input.period(&mut |samples, end_ns| {
            let mut now = || {
                let now = clock();
                if now == 0 || now < end_ns {
                    bad_clock = true;
                    u64::MAX
                } else {
                    now
                }
            };
            if let Some(listener) = ears.wake.as_mut() {
                listener.hear(samples, end_ns, &mut now);
            }
            if let Some((stop, tap)) = &mut ears.stop {
                stop.hear(tap, samples, end_ns, &mut now);
            }
        })?;
        if bad_clock {
            return Err("invalid wake listener clock".into());
        }
        tap_voice::update(voice, ears.wake.as_mut(), last, state);
        if let Some((stop, tap)) = &mut ears.stop {
            stop.after(state, tap);
        }
        last = state;
        if input.suspended() {
            begun = Instant::now();
            settled = false;
            if let Some(why) = paused(state) {
                doubted = None;
                reporter.note(why);
                healthy.get_or_insert_with(Instant::now);
            } else if doubted.get_or_insert(begun).elapsed() >= warmup {
                return Err("the mute state is unknown".into());
            }
            continue;
        }
        doubted = None;
        if !steady(state) {
            let State::Closed(reason) = state else {
                unreachable!()
            };
            let warming = matches!(
                reason,
                Reason::Gate(Closed::NoReading) | Reason::Switch(Status::Verifying)
            );
            if !settled && warming && begun.elapsed() < warmup {
                continue;
            }
            return Err(format!("the input closed, {reason}"));
        }
        settled = true;
        reporter.note("microphone: open");
        healthy.get_or_insert_with(Instant::now);
    }
    Ok(())
}

fn session(ctx: &mut Context) -> Ended {
    let Opened {
        input,
        tap,
        keys,
        clock,
    } = match ctx.mic.open() {
        Ok(opened) => opened,
        Err(reason) => {
            return Ended::Failed {
                reason,
                healthy: Duration::ZERO,
            };
        }
    };
    let mut input = input;
    if input.suspended() {
        ctx.voice.set_mute(Mute::On);
    }
    *ctx.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(tap.clone());
    let mut stop_ears = ctx.stop.as_mut().map(|stop| (stop, tap.clone()));
    let mut listener = ctx
        .detector
        .take()
        .map(|detector| Listener::new(Arc::clone(&ctx.voice), detector, tap));
    let worker = Worker::start(keys, Arc::clone(&ctx.voice));
    let mut healthy = None;
    let outcome = match &worker {
        Ok(worker) => serve(
            &ctx.voice,
            &mut *input,
            &mut Ears {
                wake: &mut listener,
                stop: stop_ears.take(),
            },
            worker,
            (&clock, ctx.pace.warmup),
            &mut ctx.reporter,
            &mut healthy,
        ),
        Err(reason) => Err(reason.clone()),
    };
    ctx.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    ctx.detector = listener.map(Listener::into_detector);
    if let Some(stop) = &mut ctx.stop {
        stop.clear();
    }
    ctx.voice.set_mute(Mute::Unknown);
    ctx.voice.set_switch(Mute::Unknown);
    let joined = worker.and_then(|worker| worker.stop(ctx.pace.join));
    ctx.voice.set_switch(Mute::Unknown);
    let closed = input.close();
    let mut fatal = Vec::new();
    if let Err(why) = &joined {
        fatal.push(why.clone());
    }
    if let Err(why) = closed {
        fatal.push(format!("closing the input failed: {why}"));
    }
    if !fatal.is_empty() {
        return Ended::Fatal(fatal.join("; "));
    }
    let outcome = match (outcome, joined) {
        (Err(reason), _) if reason != BUTTONS_ENDED => Err(reason),
        (_, Ok(Err(e))) if e.kind() != io::ErrorKind::Interrupted => {
            Err(format!("the button service failed: {e}"))
        }
        (outcome, _) => outcome,
    };
    match outcome {
        Ok(()) => Ended::Stopped,
        Err(reason) => Ended::Failed {
            reason,
            healthy: healthy.map_or(Duration::ZERO, |since| since.elapsed()),
        },
    }
}

fn capture(mut ctx: Context) {
    ctx.guard.armed = true;
    ctx.voice.set_mute(Mute::Unknown);
    ctx.voice.set_switch(Mute::Unknown);
    let mut backoff = Backoff::new(ctx.pace);
    while ctx.voice.closing().is_none() {
        match session(&mut ctx) {
            Ended::Stopped => break,
            Ended::Failed { reason, healthy } => {
                ctx.reporter.failure(
                    &format!("microphone: refused, {reason}; trying again"),
                    Instant::now(),
                );
                nap(&ctx.voice, backoff.delay(healthy), ctx.pace.tick);
            }
            Ended::Fatal(why) => {
                ctx.guard.die(&why);
                ctx.latch.finish(false);
                return;
            }
        }
    }
    ctx.guard.armed = false;
    ctx.latch.finish(true);
}

pub(crate) struct Satellite {
    pub voice: Arc<Voice>,
    pub latch: Arc<Latch>,
    context: Context,
    #[cfg(all(feature = "satellite-ring", opendot_ul9))]
    ring: Option<lights::Fitted>,
}

impl Satellite {
    pub(crate) fn new(
        mic: Box<dyn Microphone>,
        detector: Option<Detector>,
        slot: &Slot,
        voice: Voice,
        pace: Pace,
        exit: Exit,
        sink: Sink,
    ) -> Self {
        let voice = Arc::new(voice);
        let latch = Arc::new(Latch::new());
        let guard = Guard {
            voice: Arc::clone(&voice),
            exit,
            sink: Arc::clone(&sink),
            armed: false,
            #[cfg(all(feature = "satellite-ring", opendot_ul9))]
            dark: None,
        };
        Self {
            voice: Arc::clone(&voice),
            latch: Arc::clone(&latch),
            context: Context {
                mic,
                detector,
                stop: None,
                voice,
                slot: Arc::clone(slot),
                latch,
                pace,
                reporter: Reporter::new(sink, pace.repeat),
                guard,
            },
            #[cfg(all(feature = "satellite-ring", opendot_ul9))]
            ring: None,
        }
    }

    pub(crate) fn with_stop_word(mut self, parts: Option<stop_word::Parts>) -> Self {
        self.context.stop =
            parts.map(|parts| stop_word::Listener::new(Arc::clone(&self.voice), parts));
        self
    }

    #[cfg(all(feature = "satellite-ring", opendot_ul9))]
    pub(crate) fn with_lights(mut self, lights: Box<dyn lights::Lights>) -> Self {
        self.voice.set_ring(false);
        self.latch.add_party();
        let fitted = lights::Fitted::new(lights);
        self.context.guard.dark = Some(fitted.halt());
        self.ring = Some(fitted);
        self
    }

    pub(crate) fn launch(self) -> Result<JoinHandle<()>, String> {
        #[cfg(all(feature = "satellite-ring", opendot_ul9))]
        if let Some(fitted) = self.ring {
            fitted.launch(
                Arc::clone(&self.voice),
                Arc::clone(&self.latch),
                self.context.pace,
                Arc::clone(&self.context.guard.sink),
            )?;
        }
        let context = self.context;
        thread::Builder::new()
            .name("capture".into())
            .spawn(move || capture(context))
            .map_err(|e| format!("cannot start the microphone thread: {e}"))
    }
}

pub(crate) struct Built {
    pub voice: Arc<Voice>,
    pub console: crate::Console,
    pub satellite: Satellite,
}

pub(crate) fn detector(path: Option<&std::path::Path>) -> Result<Option<Detector>, String> {
    path.map(|path| Detector::load(&tap_voice::read(path, wake_word::MAX_MODEL)?))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Never;

    impl Microphone for Never {
        fn open(&mut self) -> Result<Opened, String> {
            Err("never".into())
        }
    }

    #[test]
    fn a_satellite_that_was_never_launched_neither_exits_nor_reports() {
        let calls = Arc::new(AtomicUsize::new(0));
        let exits = Arc::clone(&calls);
        let lines = Arc::clone(&calls);
        let slot: Slot = Arc::new(Mutex::new(None));
        let satellite = Satellite::new(
            Box::new(Never),
            None,
            &slot,
            Voice::synthetic(),
            Pace::default(),
            Arc::new(move |_| {
                exits.fetch_add(1, Ordering::SeqCst);
            }),
            Arc::new(move |_| {
                lines.fetch_add(1, Ordering::SeqCst);
            }),
        );
        drop(satellite);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[cfg(all(feature = "satellite-ring", opendot_ul9))]
    #[test]
    fn a_satellite_with_lights_that_was_never_launched_opens_nothing() {
        struct Counting(Arc<AtomicUsize>);

        impl lights::Lights for Counting {
            fn open(&mut self) -> Result<lights::Transfer, lights::Refusal> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(lights::Refusal::Failed("never".into()))
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let exits = Arc::clone(&calls);
        let lines = Arc::clone(&calls);
        let opens = Arc::new(AtomicUsize::new(0));
        let slot: Slot = Arc::new(Mutex::new(None));
        let satellite = Satellite::new(
            Box::new(Never),
            None,
            &slot,
            Voice::synthetic(),
            Pace::default(),
            Arc::new(move |_| {
                exits.fetch_add(1, Ordering::SeqCst);
            }),
            Arc::new(move |_| {
                lines.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .with_lights(Box::new(Counting(Arc::clone(&opens))));
        drop(satellite);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(opens.load(Ordering::SeqCst), 0);
    }
}
