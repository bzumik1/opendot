#[path = "announce/deck.rs"]
mod deck;

use crate::{
    chime,
    http_source::{self, Body, Limits, Origin, Refusal},
    output::{Activity, Order, Output, Playback, Transport},
    pcm::{Attenuated, Format, Sink},
    speech::{Completion, Speaker},
    timers::{ALARM_WAIT, Chimer, Declined, Heard, INSIST, Listener, Pass, Sound, Speech, Started},
    wav::{DecodeError, Decoder},
};
use std::{
    f64::consts::PI,
    fs::{File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    panic::{self, AssertUnwindSafe},
    path::Path,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub use deck::{Desk, Pace};

const MAX_WORKERS: usize = 2;
const REAP_STEP: Duration = Duration::from_millis(2);
const LEAD_IN: Duration = Duration::from_secs(5);
const STOPPING: &str = "the agent is stopping";
const CHIME_BLOCK: usize = 1920;
const CHIME_PIECE: usize = CHIME_BLOCK / 4;
const PIECES_PER_SECOND: usize = 200;
const ALARM_FIRST: &str = "the alarm that is due goes first";
const CUE_FORMAT: Format = Format {
    rate: 48_000,
    channels: 1,
};
const CUE_TONES: [(f64, f64); 2] = [(880.0, 0.07), (1320.0, 0.09)];
const CUE_AMPLITUDE: f64 = 0.25;
const CUE_FADE_S: f64 = 0.005;
#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
const SINK_LEAD: Duration = Duration::from_millis(50);
#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
const SINK_SLICE: Duration = Duration::from_millis(10);
#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
const MAX_CAPTURE_BYTES: u64 = 64 << 20;

pub type Device = Box<dyn Sink + Send>;

#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
pub struct SoftwareSink {
    lead: Duration,
    base: Instant,
    rate: u32,
    channels: u16,
    frames: u64,
}

#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
impl SoftwareSink {
    pub fn new(lead: Duration) -> Self {
        Self {
            lead,
            base: Instant::now(),
            rate: CUE_FORMAT.rate,
            channels: CUE_FORMAT.channels,
            frames: 0,
        }
    }

    fn end(&self) -> Instant {
        self.base + Duration::from_secs_f64(self.frames as f64 / f64::from(self.rate))
    }

    fn wait_until(target: Instant, cancel: &AtomicBool) -> bool {
        loop {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            let now = Instant::now();
            if now >= target {
                return true;
            }
            thread::sleep((target - now).min(SINK_SLICE));
        }
    }
}

impl Default for SoftwareSink {
    fn default() -> Self {
        Self::new(SINK_LEAD)
    }
}

impl Sink for SoftwareSink {
    fn started(&mut self) -> bool {
        self.frames > 0
    }

    fn begin(&mut self, format: Format) {
        self.base = self.end().max(Instant::now());
        self.rate = format.rate;
        self.channels = format.channels;
        self.frames = 0;
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        let now = Instant::now();
        if self.end() < now {
            self.base = now;
            self.frames = 0;
        }
        self.frames += (pcm.len() / (usize::from(self.channels) * 2)) as u64;
        Self::wait_until(
            self.end().checked_sub(self.lead).unwrap_or(self.base),
            cancel,
        )
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        Self::wait_until(self.end(), cancel)
    }

    fn discard(&mut self) {
        self.base = Instant::now();
        self.frames = 0;
    }
}

#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
pub struct Capture<S> {
    sink: S,
    file: Option<File>,
    written: u64,
}

#[cfg_attr(
    all(feature = "speaker-output", not(feature = "simulated-output")),
    allow(dead_code)
)]
impl<S: Sink> Capture<S> {
    pub fn create(sink: S, path: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("cannot create the capture file: {e}"))?;
        Ok(Self {
            sink,
            file: Some(file),
            written: 0,
        })
    }
}

impl<S: Sink> Sink for Capture<S> {
    fn begin(&mut self, format: Format) {
        if self.file.is_some() {
            eprintln!(
                "announce: capturing from byte {}, {} Hz {} ch",
                self.written, format.rate, format.channels
            );
        }
        self.sink.begin(format);
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        if let Some(file) = &mut self.file {
            self.written += pcm.len() as u64;
            if self.written > MAX_CAPTURE_BYTES || file.write_all(pcm).is_err() {
                eprintln!("announce: the capture ends, the file is full");
                self.file = None;
            }
        }
        self.sink.write(pcm, cancel)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        self.sink.drain(cancel)
    }

    fn discard(&mut self) {
        self.sink.discard();
    }

    fn started(&mut self) -> bool {
        self.sink.started()
    }

    fn keep(&mut self, cancel: &AtomicBool) -> bool {
        self.sink.keep(cancel)
    }

    fn healthy(&self) -> bool {
        self.sink.healthy()
    }

    fn owns_volume(&self) -> bool {
        self.sink.owns_volume()
    }
}

pub fn cue() -> &'static [u8] {
    static CUE: OnceLock<Vec<u8>> = OnceLock::new();
    CUE.get_or_init(|| {
        let rate = f64::from(CUE_FORMAT.rate);
        let mut pcm = Vec::new();
        for (frequency, seconds) in CUE_TONES {
            let count = (seconds * rate) as usize;
            for index in 0..count {
                let t = index as f64 / rate;
                let edge = t.min(seconds - t).min(CUE_FADE_S) / CUE_FADE_S;
                let envelope = 0.5 - 0.5 * (PI * edge).cos();
                let sample = CUE_AMPLITUDE * envelope * (2.0 * PI * frequency * t).sin();
                pcm.extend_from_slice(&((sample * f64::from(i16::MAX)) as i16).to_le_bytes());
            }
        }
        pcm
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Finished,
    Stopped,
    Replaced,
    Interrupted,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub cue: Duration,
    pub response: Option<Duration>,
    pub first_block: Option<Duration>,
    pub format: Option<Format>,
    pub frames: u64,
    pub seconds: f64,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Speech,
    Chime,
}

#[derive(Clone)]
struct Job {
    id: u64,
    part: Part,
    cancel: Arc<AtomicBool>,
    fetch: Arc<AtomicBool>,
    why: Arc<OnceLock<Outcome>>,
}

impl Job {
    fn end(&self, why: Outcome) {
        let _ = self.why.set(why);
        self.cancel.store(true, Ordering::SeqCst);
        self.fetch.store(true, Ordering::SeqCst);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct State {
    next_id: u64,
    current: Option<Job>,
    speaking: bool,
    drained: Option<u64>,
    audible: Option<(u64, Instant)>,
    hushed: Option<Instant>,
    armed: (u64, Option<Pass>),
    pending: Option<(u64, Option<Instant>, u64)>,
    next: Option<Work>,
    deck: deck::Deck,
    closed: bool,
    #[cfg(test)]
    last: Option<Report>,
    #[cfg(test)]
    reported: u64,
}

impl State {
    fn waiting(&self) -> bool {
        !self.deck.sounding
            && self
                .current
                .as_ref()
                .is_some_and(|job| self.drained == Some(job.id))
    }

    fn overdue(&self, now: Instant) -> bool {
        match (self.speech(), self.armed.1) {
            (Speech::Silent(quiet), Some(pass)) => pass.overdue(quiet, now),
            _ => false,
        }
    }

    fn guarded(&self, now: Instant) -> bool {
        self.pending.is_some_and(|(id, from, _)| {
            from.is_some_and(|from| now >= from)
                && self.current.as_ref().is_some_and(|job| job.id == id)
        })
    }

    fn alarm_next(&self, now: Instant) -> bool {
        self.armed.1.is_some_and(|pass| pass.due <= now)
            && self
                .current
                .as_ref()
                .is_none_or(|job| job.part == Part::Chime)
    }

    fn drop_next(&mut self) -> bool {
        self.next
            .take()
            .is_some_and(|(task, _)| !task.job.cancelled())
    }

    fn outranked(&self, began: Instant) -> bool {
        self.armed.1.is_some_and(|pass| {
            let quiet = self
                .hushed
                .map_or(Duration::ZERO, |since| began.duration_since(since));
            pass.due <= began && pass.overdue(quiet, began)
        })
    }

    fn speech(&self) -> Speech {
        match &self.current {
            Some(job)
                if job.part == Part::Speech
                    && self
                        .audible
                        .is_some_and(|(id, began)| id == job.id && !self.outranked(began)) =>
            {
                Speech::Sounding
            }
            Some(job) if job.part == Part::Speech => {
                Speech::Silent(self.hushed.map_or(Duration::ZERO, |since| since.elapsed()))
            }
            _ => Speech::None,
        }
    }
}

type Lost = Option<(u64, Heard)>;

struct Shared {
    output: Arc<Output>,
    sink: Mutex<Attenuated<Device>>,
    state: Mutex<State>,
    changed: Condvar,
    workers: AtomicUsize,
    unhealthy: AtomicBool,
    handles: Mutex<Vec<JoinHandle<()>>>,
    listener: OnceLock<Listener>,
    #[cfg(test)]
    starved: AtomicBool,
}

fn reap(handles: &mut Vec<JoinHandle<()>>, shared: &Shared) {
    let mut index = 0;
    while index < handles.len() {
        if handles[index].is_finished() {
            if handles.swap_remove(index).join().is_err() {
                shared.fail_output();
            }
        } else {
            index += 1;
        }
    }
}

impl Shared {
    fn fail_output(&self) {
        if !self.unhealthy.swap(true, Ordering::SeqCst) {
            eprintln!("announce: output failed permanently, playback and voice input disabled");
            self.output.fail();
        }
    }

    fn builder(&self) -> thread::Builder {
        let builder = thread::Builder::new();
        #[cfg(test)]
        if self.starved.load(Ordering::SeqCst) {
            return builder.stack_size(1 << 60);
        }
        builder
    }

    fn healthy(&self) -> bool {
        !self.unhealthy.load(Ordering::SeqCst)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn handles(&self) -> MutexGuard<'_, Vec<JoinHandle<()>>> {
        self.handles.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, state: &State) {
        let speech = if state.speaking {
            Activity::Playing
        } else {
            Activity::Idle
        };
        self.output
            .set_activity(state.deck.activity().unwrap_or(speech));
        self.changed.notify_all();
    }

    fn started(&self, id: u64) {
        let mut state = self.lock();
        if state.current.as_ref().is_some_and(|job| job.id == id) {
            state.speaking = true;
            self.publish(&state);
        }
    }

    fn drained(&self, id: u64) {
        let mut state = self.lock();
        if state.current.as_ref().is_some_and(|job| job.id == id) {
            state.drained = Some(id);
            if state.audible.take().is_some_and(|(heard, _)| heard == id) {
                state.hushed = Some(Instant::now());
            }
            self.changed.notify_all();
        }
    }

    fn sounding(&self, id: u64) -> bool {
        let mut state = self.lock();
        if state.current.as_ref().is_none_or(|job| job.id != id) {
            return false;
        }
        if state.overdue(Instant::now()) {
            let lost = self.take(&mut state, |_| true, Outcome::Replaced);
            drop(state);
            self.tell(lost);
            return false;
        }
        state.drained = None;
        state.next_id += 1;
        state.speaking = true;
        self.publish(&state);
        true
    }

    fn playing(&self, id: u64) {
        let mut state = self.lock();
        if state.current.as_ref().is_none_or(|job| job.id != id) {
            return;
        }
        if state.overdue(Instant::now()) {
            let lost = self.take(&mut state, |_| true, Outcome::Replaced);
            drop(state);
            self.tell(lost);
            return;
        }
        state.audible = Some((id, Instant::now()));
    }

    fn begun(&self, id: u64) {
        let mut state = self.lock();
        if state.current.as_ref().is_some_and(|job| job.id == id)
            && let Some((_, _, revision)) = state.pending.take_if(|pending| pending.0 == id)
        {
            if state.armed.0 == revision {
                state.armed.1 = None;
            }
            drop(state);
            self.tell(Some((id, Heard::Begun)));
        }
    }

    fn ended(&self, id: u64, outcome: &Outcome) {
        let lost = Self::lose(&mut self.lock(), id, outcome);
        self.tell(lost);
    }

    fn lose(state: &mut State, id: u64, why: &Outcome) -> Lost {
        state.pending.take_if(|pending| pending.0 == id)?;
        let heard = match why {
            Outcome::Replaced => Heard::Replaced,
            Outcome::Interrupted => Heard::Interrupted,
            _ => Heard::Ended,
        };
        Some((id, heard))
    }

    fn tell(&self, lost: Lost) {
        if let (Some((id, heard)), Some(listener)) = (lost, self.listener.get()) {
            listener(id, heard);
        }
    }

    fn finished(&self, id: u64) {
        let mut state = self.lock();
        if state.current.as_ref().is_some_and(|job| job.id == id) {
            state.current = None;
            state.speaking = false;
            self.publish(&state);
        }
    }

    #[must_use]
    fn end_job(&self, id: u64, why: Outcome) -> Lost {
        self.take(&mut self.lock(), |job| job.id == id, why)
    }

    #[must_use]
    fn take(&self, state: &mut State, wanted: impl FnOnce(&Job) -> bool, why: Outcome) -> Lost {
        let job = state.current.take_if(|job| wanted(job))?;
        let lost = Self::lose(state, job.id, &why);
        job.end(why);
        state.speaking = false;
        self.publish(state);
        lost
    }
}

type Work = (Task, Option<Completion>);

struct Worker {
    shared: Arc<Shared>,
    left: bool,
}

impl Worker {
    fn next(&mut self) -> Option<Work> {
        let mut state = self.shared.lock();
        if self.shared.workers.load(Ordering::SeqCst) == 1
            && let Some(work) = state.next.take()
        {
            return Some(work);
        }
        self.shared.workers.fetch_sub(1, Ordering::SeqCst);
        self.left = true;
        None
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if thread::panicking() {
            self.shared.fail_output();
        }
        while !self.left {
            if let Some((task, _)) = self.next() {
                let _ = self.shared.end_job(task.job.id, Outcome::Stopped);
            }
        }
    }
}

type Listening = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct Player {
    sources: Vec<Origin>,
    limits: Limits,
    listening: Listening,
    shared: Arc<Shared>,
    desk: Arc<Desk>,
}

impl Player {
    pub fn new(
        sources: Vec<Origin>,
        limits: Limits,
        sink: Device,
        output: Arc<Output>,
        listening: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        let listening: Listening = listening.into();
        let input = Arc::clone(&listening);
        Self {
            sources,
            limits,
            listening,
            desk: Arc::new(Desk {
                origins: Vec::new(),
                limits: Limits::media(),
                pace: Pace::default(),
                engaged: Box::new(move || input()),
            }),
            shared: Arc::new(Shared {
                sink: Mutex::new(Attenuated::new(sink, Arc::clone(&output))),
                output,
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
                workers: AtomicUsize::new(0),
                listener: OnceLock::new(),
                unhealthy: AtomicBool::new(false),
                handles: Mutex::default(),
                #[cfg(test)]
                starved: AtomicBool::new(false),
            }),
        }
    }

    pub fn with_desk(mut self, desk: Desk) -> Self {
        self.desk = Arc::new(desk);
        self
    }

    fn admit(&self, url: &str) -> Result<Target, String> {
        let mut refusal = Refusal::NotApproved;
        for origin in &self.sources {
            match origin.admit(url) {
                Ok(path) => {
                    return Ok(Target {
                        origin: origin.clone(),
                        path: path.to_string(),
                    });
                }
                Err(reason) => refusal = reason,
            }
        }
        Err(refusal.describe())
    }

    fn refuse_broken(&self) -> Result<(), String> {
        if self.shared.healthy() {
            Ok(())
        } else {
            Err(output_failed())
        }
    }

    fn worker(&self, slots: usize) -> Result<Worker, String> {
        self.shared
            .workers
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |workers| {
                (workers < slots).then_some(workers + 1)
            })
            .map_err(|_| "busy with earlier announcements")?;
        Ok(Worker {
            shared: Arc::clone(&self.shared),
            left: false,
        })
    }

    fn spawn(&self, mut worker: Worker, work: Work) -> Result<(), String> {
        let job = work.0.job.clone();
        let mut handles = self.shared.handles();
        let spawned = self
            .shared
            .builder()
            .name("announce".into())
            .spawn(move || {
                let mut next = Some(work);
                while let Some((task, done)) = next {
                    let shared = &worker.shared;
                    let report = task.run(shared);
                    log_end(&report);
                    let outcome = report.outcome.clone();
                    let played = outcome == Outcome::Finished;
                    #[cfg(test)]
                    {
                        let mut state = shared.lock();
                        if state.reported < task.job.id {
                            state.reported = task.job.id;
                            state.last = Some(report);
                        }
                    }
                    shared.finished(task.job.id);
                    shared.ended(task.job.id, &outcome);
                    if let Some(done) = done {
                        done.finish(played);
                    }
                    next = worker.next();
                }
            });
        let Ok(handle) = spawned else {
            drop(handles);
            let _ = self.shared.end_job(job.id, Outcome::Stopped);
            return Err("cannot start a thread".into());
        };
        reap(&mut handles, &self.shared);
        handles.push(handle);
        Ok(())
    }

    pub fn wait_closed(&self, deadline: Instant) -> bool {
        if !self.shared.lock().closed {
            return false;
        }
        loop {
            {
                let mut handles = self.shared.handles();
                reap(&mut handles, &self.shared);
                if handles.is_empty() && self.shared.workers.load(Ordering::SeqCst) == 0 {
                    return self.shared.healthy();
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            thread::sleep(remaining.min(REAP_STEP));
        }
    }

    pub fn close(&self) {
        let mut state = self.shared.lock();
        state.closed = true;
        state.deck.end();
        let lost = self.shared.take(&mut state, |_| true, Outcome::Stopped);
        self.shared.publish(&state);
        drop(state);
        self.shared.tell(lost);
    }

    fn take_over(
        &self,
        work: impl FnOnce(Job) -> Work,
    ) -> Result<(u64, Option<(Worker, Work)>), String> {
        let mut state = self.shared.lock();
        let now = Instant::now();
        let full = self.shared.workers.load(Ordering::SeqCst) >= MAX_WORKERS;
        if state.guarded(now) || (full && state.alarm_next(now)) {
            return Err(ALARM_FIRST.into());
        }
        if state.closed {
            return Err(STOPPING.into());
        }
        let (job, lost) = self.replace_locked(&mut state, Part::Speech);
        let id = job.id;
        let work = work(job);
        let ready = match self.worker(MAX_WORKERS) {
            Ok(worker) => Some((worker, work)),
            Err(_) => {
                state.next = Some(work);
                None
            }
        };
        drop(state);
        self.shared.tell(lost);
        Ok((id, ready))
    }

    fn replace_locked(&self, state: &mut State, part: Part) -> (Job, Lost) {
        if state.drop_next() {
            eprintln!("announce: dropped before it started");
        }
        state.next_id += 1;
        let job = Job {
            id: state.next_id,
            part,
            cancel: Arc::default(),
            fetch: Arc::default(),
            why: Arc::default(),
        };
        state.hushed = Some(Instant::now());
        let mut lost = None;
        if let Some(previous) = state.current.replace(job.clone()) {
            lost = Shared::lose(state, previous.id, &Outcome::Replaced);
            previous.end(Outcome::Replaced);
        }
        self.shared.changed.notify_all();
        (job, lost)
    }
}

impl Player {
    #[cfg(test)]
    pub(crate) fn limits(&self) -> Limits {
        self.limits
    }

    fn begin(&self, url: &str, order: Order) -> Result<(), String> {
        self.refuse_broken()?;
        let target = self.admit(url)?;
        let (_, ready) = self.take_over(|job| {
            let task = Task {
                sound: None,
                cue: true,
                targets: vec![target],
                limits: self.limits,
                order,
                job,
            };
            (task, None)
        })?;
        if (self.listening)() {
            self.interrupt();
            return Err("the voice input is open".into());
        }
        ready.map_or(Ok(()), |(worker, work)| self.spawn(worker, work))
    }
}

impl Playback for Player {
    fn announce(&self, url: &str, order: Order) -> Result<(), String> {
        self.begin(url, order)
    }

    fn play(&self, url: &str, order: Order) -> Result<(), String> {
        self.cue_up(url, order, true)
    }

    fn enqueue(&self, url: &str, order: Order) -> Result<(), String> {
        self.cue_up(url, order, false)
    }

    fn transport(&self, transport: Transport) {
        self.steer(transport);
    }

    fn stop(&self) {
        let mut state = self.shared.lock();
        state.deck.end();
        let lost = self
            .shared
            .take(&mut state, |job| job.part != Part::Chime, Outcome::Stopped);
        self.shared.publish(&state);
        drop(state);
        self.shared.tell(lost);
    }
}

impl Chimer for Player {
    fn hold(&self, revision: u64) -> Option<Instant> {
        let mut state = self.shared.lock();
        if revision != state.armed.0 || state.speech() != Speech::None {
            return None;
        }
        let pass = state.armed.1.as_mut()?;
        let now = Instant::now();
        if now >= pass.due + INSIST {
            return None;
        }
        pass.held = pass.held.max(now);
        Some(now)
    }

    fn chime(&self, sound: Sound, insist: bool, busy: bool) -> Result<Started, Declined> {
        let refused = |speech, reason: &str| Declined {
            speech,
            reason: reason.into(),
        };
        let input = || refused(Speech::Input, "the voice input is open");
        if !self.shared.healthy() {
            return Err(refused(Speech::None, &output_failed()));
        }
        if (self.listening)() {
            return Err(input());
        }
        let (worker, job, lost) = {
            let mut state = self.shared.lock();
            let speech = state.speech();
            let refused = |reason: &str| refused(speech, reason);
            let alarm = matches!(sound, Sound::Finished(_));
            let overdue = alarm && state.overdue(Instant::now());
            if busy && !overdue {
                return Err(refused("Assist is active"));
            }
            match state.current.as_ref().map(|job| job.part) {
                None if alarm || !state.deck.sounding => {}
                Some(Part::Chime) => return Err(refused("another sound is playing")),
                Some(Part::Speech) if alarm && (insist || overdue) => {}
                _ => return Err(refused("the output is in use")),
            }
            if state.closed {
                return Err(refused(STOPPING));
            }
            let slots = MAX_WORKERS + usize::from(alarm);
            let worker = self.worker(slots).map_err(|reason| refused(&reason))?;
            let (job, lost) = self.replace_locked(&mut state, Part::Chime);
            state.speaking = false;
            state.pending = alarm.then(|| {
                let from = if insist || overdue {
                    Some(Instant::now())
                } else {
                    let deadline = |pass: Pass| (pass.held + ALARM_WAIT).min(pass.due + INSIST);
                    state.armed.1.map(deadline)
                };
                (job.id, from, state.armed.0)
            });
            self.shared.publish(&state);
            (worker, job, lost)
        };
        self.shared.tell(lost);
        let id = job.id;
        if (self.listening)() {
            let _ = self.shared.end_job(id, Outcome::Interrupted);
            return Err(input());
        }
        let task = Task {
            sound: Some(sound),
            cue: false,
            targets: Vec::new(),
            limits: self.limits,
            order: Order::now(),
            job,
        };
        self.spawn(worker, (task, None))
            .map_err(|reason| refused(Speech::None, &reason))?;
        Ok(Started {
            id,
            length: chime::length(sound),
            pending: matches!(sound, Sound::Finished(_)),
        })
    }

    fn silence(&self, id: u64) {
        let lost = self.shared.end_job(id, Outcome::Stopped);
        self.shared.tell(lost);
    }

    fn listen(&self, listener: Listener) {
        let _ = self.shared.listener.set(listener);
    }

    fn arm(&self, revision: u64, pass: Option<Pass>) {
        let mut state = self.shared.lock();
        if revision > state.armed.0 {
            state.armed = (revision, pass);
        }
    }
}

impl Speaker for Player {
    fn speak(&self, urls: &[&str], order: Order, done: Completion) -> Result<u64, String> {
        self.refuse_broken()?;
        let targets = urls
            .iter()
            .map(|url| self.admit(url))
            .collect::<Result<Vec<_>, _>>()?;
        let (id, ready) = self.take_over(|job| {
            let task = Task {
                sound: None,
                cue: false,
                targets,
                limits: self.limits,
                order,
                job,
            };
            (task, Some(done))
        })?;
        if let Some((worker, work)) = ready {
            self.spawn(worker, work)?;
        }
        Ok(id)
    }

    fn hush(&self, id: u64) {
        let lost = self.shared.end_job(id, Outcome::Stopped);
        self.shared.tell(lost);
    }

    fn interrupt(&self) {
        let mut state = self.shared.lock();
        state.deck.interrupt();
        let lost = self.shared.take(&mut state, |_| true, Outcome::Interrupted);
        drop(state);
        self.shared.tell(lost);
    }

    fn generation(&self) -> u64 {
        self.shared.lock().next_id
    }

    fn playing(&self) -> bool {
        let state = self.shared.lock();
        state.current.is_some() || state.deck.sounding
    }

    fn quiet(&self) -> bool {
        let state = self.shared.lock();
        self.shared.workers.load(Ordering::SeqCst) == 0 && !state.deck.sounding
    }

    fn healthy(&self) -> bool {
        self.shared.healthy()
    }

    fn hearing(&self) -> Option<(u64, bool)> {
        let state = self.shared.lock();
        let waiting = state.waiting();
        let quiet = state.current.is_none()
            && !state.deck.sounding
            && self.shared.workers.load(Ordering::SeqCst) == 0;
        (waiting || quiet).then_some((state.next_id, waiting))
    }

    fn claim(&self, generation: u64) -> bool {
        let mut state = self.shared.lock();
        let claimed = state.next_id == generation && state.waiting();
        let lost = claimed
            .then(|| self.shared.take(&mut state, |_| true, Outcome::Interrupted))
            .flatten();
        drop(state);
        self.shared.tell(lost);
        claimed
    }
}

#[derive(Clone)]
struct Target {
    origin: Origin,
    path: String,
}

struct Task {
    sound: Option<Sound>,
    cue: bool,
    targets: Vec<Target>,
    limits: Limits,
    order: Order,
    job: Job,
}

type Opened = (Decoder<Body>, Vec<u8>);

impl Task {
    fn run(&self, shared: &Shared) -> Report {
        let report = Report {
            cue: Duration::ZERO,
            response: None,
            first_block: None,
            format: None,
            frames: 0,
            seconds: 0.0,
            outcome: Outcome::Finished,
        };
        let mut sink = shared.sink.lock().unwrap_or_else(|error| {
            shared.fail_output();
            error.into_inner()
        });
        let report = self.run_locked(shared, &mut sink, report);
        if !sink.healthy() {
            shared.fail_output();
        }
        report
    }

    fn run_locked(
        &self,
        shared: &Shared,
        sink: &mut Attenuated<Device>,
        mut report: Report,
    ) -> Report {
        if !shared.healthy() || !sink.healthy() {
            report.outcome = match self.job.why.get() {
                Some(why) if self.job.cancelled() => why.clone(),
                _ => Outcome::Failed(output_failed()),
            };
            return report;
        }
        let mut pending = false;
        let played = panic::catch_unwind(AssertUnwindSafe(|| {
            let result = self.play(shared, &mut *sink, &mut report, &mut pending);
            (result, !pending || sink.drain(&self.job.cancel))
        }));
        let (mut result, drained) = played.unwrap_or_else(|panic| {
            sink.discard();
            panic::resume_unwind(panic)
        });
        if self.job.cancelled() {
            sink.discard();
            report.outcome = self.job.why.get().cloned().unwrap_or(Outcome::Stopped);
            return report;
        }
        if !drained {
            sink.discard();
            if result.is_ok() {
                result = Err(output_failed());
            }
        }
        if let Err(reason) = result {
            report.outcome = Outcome::Failed(reason);
        }
        report
    }

    fn play(
        &self,
        shared: &Shared,
        sink: &mut (dyn Sink + Send),
        report: &mut Report,
        pending: &mut bool,
    ) -> Result<(), String> {
        if let Some(sound) = self.sound {
            return self.synthesized(shared, sink, report, pending, sound);
        }
        let mut targets = self.targets.iter();
        if self.cue
            && let Some(target) = targets.next()
        {
            if self.job.cancelled() {
                return Ok(());
            }
            let opened = self.cued(shared, sink, report, target, pending)?;
            *pending = true;
            self.stream(shared, sink, report, opened)?;
        }
        while let Some(target) = targets.next() {
            if self.job.cancelled() {
                return Ok(());
            }
            let before = !targets.as_slice().is_empty();
            let played = self.sounded(shared, sink, report, target, pending, before);
            match played {
                Err(reason) if before && !self.job.cancelled() && reason != output_failed() => {
                    eprintln!("announce: the sound before the message failed: {reason}");
                }
                played => played?,
            }
        }
        Ok(())
    }

    fn sounded(
        &self,
        shared: &Shared,
        sink: &mut (dyn Sink + Send),
        report: &mut Report,
        target: &Target,
        pending: &mut bool,
        before: bool,
    ) -> Result<(), String> {
        let opened = if *pending {
            self.drained(shared, sink, report, target, pending)?
        } else {
            shared.drained(self.job.id);
            let limit = if before { LEAD_IN } else { Duration::MAX };
            self.open_within(report, target, limit)?
        };
        *pending = true;
        self.stream(shared, sink, report, opened)
    }

    fn synthesized(
        &self,
        shared: &Shared,
        sink: &mut (dyn Sink + Send),
        report: &mut Report,
        pending: &mut bool,
        sound: Sound,
    ) -> Result<(), String> {
        let pcm = chime::pcm(sound);
        if self.job.cancelled() {
            return Ok(());
        }
        sink.begin(chime::FORMAT);
        *pending = true;
        report.format = Some(chime::FORMAT);
        let mut rest = pcm.as_slice();
        let mut silent = matches!(sound, Sound::Finished(_));
        while !rest.is_empty() {
            let size = if silent { CHIME_PIECE } else { CHIME_BLOCK };
            let (block, left) = rest.split_at(rest.len().min(size));
            rest = left;
            if !sink.write(block, &self.job.cancel) {
                return Err(output_failed());
            }
            report.frames += (block.len() / chime::FORMAT.frame_bytes()) as u64;
            if silent && sink.started() {
                silent = false;
                shared.begun(self.job.id);
            }
        }
        report.seconds = report.frames as f64 / f64::from(chime::FORMAT.rate);
        Ok(())
    }

    fn cued(
        &self,
        shared: &Shared,
        sink: &mut (dyn Sink + Send),
        report: &mut Report,
        target: &Target,
        pending: &mut bool,
    ) -> Result<Opened, String> {
        let cancel = &*self.job.cancel;
        sink.begin(CUE_FORMAT);
        *pending = true;
        report.cue = self.order.received.elapsed();
        shared.started(self.job.id);
        self.alongside(report, target, || {
            let written = sink.write(cue(), cancel);
            *pending = !written;
            let drained = written && sink.drain(cancel);
            if drained {
                shared.drained(self.job.id);
            }
            drained
        })
    }

    fn drained(
        &self,
        shared: &Shared,
        sink: &mut (dyn Sink + Send),
        report: &mut Report,
        target: &Target,
        pending: &mut bool,
    ) -> Result<Opened, String> {
        let cancel = &*self.job.cancel;
        self.alongside(report, target, || {
            let drained = sink.drain(cancel);
            *pending = false;
            if drained {
                shared.drained(self.job.id);
            }
            drained
        })
    }

    fn alongside(
        &self,
        report: &mut Report,
        target: &Target,
        output: impl FnOnce() -> bool + Send,
    ) -> Result<Opened, String> {
        let first = OnceLock::new();
        let fetch = &*self.job.fetch;
        let lost = || {
            let _ = first.set(output_failed());
            fetch.store(true, Ordering::SeqCst);
        };
        let opened = thread::scope(|scope| {
            let playing = thread::Builder::new()
                .name("output".into())
                .spawn_scoped(scope, || {
                    if !output() {
                        lost();
                    }
                })
                .map_err(|_| "cannot start a thread")?;
            let opened = self.open(report, target);
            if let Err(reason) = &opened {
                let _ = first.set(reason.clone());
            }
            if playing.join().is_err() {
                lost();
            }
            Ok::<_, String>(opened)
        })?;
        match first.into_inner() {
            Some(reason) => Err(reason),
            None => opened,
        }
    }

    fn stream(
        &self,
        shared: &Shared,
        sink: &mut (dyn Sink + Send),
        report: &mut Report,
        (mut decoder, first): Opened,
    ) -> Result<(), String> {
        let cancel = &*self.job.cancel;
        let format = decoder.format();
        if !shared.sounding(self.job.id) {
            return Ok(());
        }
        sink.begin(format);
        let piece = format.rate as usize / PIECES_PER_SECOND * format.frame_bytes();
        let mut silent = true;
        let mut write = |sink: &mut (dyn Sink + Send), mut block: &[u8]| -> Result<(), String> {
            let frames = block.len() / format.frame_bytes();
            report.frames += frames as u64;
            report.seconds += frames as f64 / f64::from(format.rate);
            while !block.is_empty() {
                let size = if silent { piece } else { block.len() };
                let (now, later) = block.split_at(block.len().min(size));
                block = later;
                if !sink.write(now, cancel) {
                    return Err(output_failed());
                }
                if silent && sink.started() {
                    silent = false;
                    shared.playing(self.job.id);
                }
            }
            Ok(())
        };
        let mut rest = || -> Result<(), String> {
            write(sink, &first)?;
            decoder.source().tells_when_silent();
            loop {
                match decoder.next_block() {
                    Ok(Some(block)) => write(sink, block)?,
                    Ok(None) => return Ok(()),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        if !sink.keep(cancel) {
                            return Err(output_failed());
                        }
                    }
                    Err(e) => return Err(failed(DecodeError::Io(e))),
                }
            }
        };
        let written = rest();
        if silent {
            shared.playing(self.job.id);
        }
        written
    }

    fn open(&self, report: &mut Report, target: &Target) -> Result<Opened, String> {
        self.open_within(report, target, Duration::MAX)
    }

    fn open_within(
        &self,
        report: &mut Report,
        target: &Target,
        limit: Duration,
    ) -> Result<Opened, String> {
        let cancel = Arc::clone(&self.job.fetch);
        let late = Instant::now() + self.limits.response.min(limit);
        let mut body = http_source::fetch(
            &target.origin,
            &target.path,
            self.limits,
            Some(late),
            cancel,
            &self.order,
        )
        .map_err(Refusal::describe)?;
        report.response = Some(body.responded - self.order.received);
        body.within(late, Refusal::ResponseTimeout);
        let mut decoder = Decoder::open(body).map_err(failed)?;
        report.format = Some(decoder.format());
        let first = decoder
            .next_block()
            .map_err(|e| failed(DecodeError::Io(e)))?
            .ok_or("no audio in the stream")?
            .to_vec();
        if Instant::now() >= late {
            return Err(Refusal::ResponseTimeout.describe());
        }
        decoder.source().stalls_after(self.limits.stall);
        report.first_block = Some(self.order.received.elapsed());
        log_start(report, self.cue);
        Ok((decoder, first))
    }
}

fn output_failed() -> String {
    "the output failed".into()
}

fn failed(error: DecodeError) -> String {
    match error {
        DecodeError::Wav(wav) => wav.describe().into(),
        DecodeError::Io(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            "stream ended early".into()
        }
        DecodeError::Io(io) => Refusal::from_io(&io).describe(),
    }
}

fn millis(duration: Duration) -> String {
    format!("{:.1} ms", duration.as_secs_f64() * 1000.0)
}

fn log_start(report: &Report, cued: bool) {
    let (Some(response), Some(first), Some(format)) =
        (report.response, report.first_block, report.format)
    else {
        return;
    };
    let cue = if cued {
        format!("cue {}, ", millis(report.cue))
    } else {
        String::new()
    };
    eprintln!(
        "announce: first block {} after the command ({cue}source response {}, decode {}), {} Hz {} ch",
        millis(first),
        millis(response),
        millis(first.saturating_sub(response)),
        format.rate,
        format.channels
    );
}

fn log_end(report: &Report) {
    let outcome = match &report.outcome {
        Outcome::Finished => "finished".to_string(),
        Outcome::Stopped => "stopped".to_string(),
        Outcome::Replaced => "replaced".to_string(),
        Outcome::Interrupted => "interrupted by the voice input".to_string(),
        Outcome::Failed(reason) => format!("failed: {reason}"),
    };
    eprintln!(
        "announce: ended ({outcome}) after {:.2} s of stream audio",
        report.seconds
    );
}

#[cfg(test)]
#[path = "announce/alarm_tests.rs"]
pub(crate) mod alarm_tests;

#[cfg(all(test, feature = "speaker-output"))]
#[path = "announce/silence_tests.rs"]
mod silence_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        api::{
            fnv1_hash,
            tests::{KEY, NoiseClient, noise_config, start},
        },
        http_source::tests::{origin, quick, read_request, serve, serve_within},
        output::{self, Level},
        speech::Ticket,
        wav::{
            BLOCK_BYTES,
            tests::{header, pcm},
        },
    };
    use std::{
        io::Write,
        net::{SocketAddr, TcpListener},
        sync::mpsc,
    };

    #[derive(Default)]
    struct Record {
        formats: Vec<Format>,
        stream: Vec<u8>,
        cue_bytes: usize,
        largest_block: usize,
        discards: usize,
        plain: bool,
    }

    struct RecordingSink(Arc<Mutex<Record>>, mpsc::Sender<()>);

    impl Sink for RecordingSink {
        fn begin(&mut self, format: Format) {
            let mut record = self.0.lock().unwrap();
            if record.formats.len() == 2 {
                *record = Record::default();
            }
            record.formats.push(format);
        }

        fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
            let mut record = self.0.lock().unwrap();
            record.largest_block = record.largest_block.max(pcm.len());
            if record.formats.len() == 1 && !record.plain {
                record.cue_bytes += pcm.len();
            } else {
                if record.stream.is_empty() {
                    let _ = self.1.send(());
                }
                record.stream.extend_from_slice(pcm);
            }
            !cancel.load(Ordering::SeqCst)
        }

        fn drain(&mut self, cancel: &AtomicBool) -> bool {
            !cancel.load(Ordering::SeqCst)
        }

        fn discard(&mut self) {
            self.0.lock().unwrap().discards += 1;
        }
    }

    #[derive(Default)]
    pub(crate) struct Gate {
        open: Mutex<bool>,
        entered: Mutex<usize>,
        changed: std::sync::Condvar,
    }

    impl Gate {
        fn enter(&self) {
            *self.entered.lock().unwrap() += 1;
            self.changed.notify_all();
            let (open, _) = self
                .changed
                .wait_timeout_while(self.open.lock().unwrap(), Duration::from_secs(3), |open| {
                    !*open
                })
                .unwrap();
            assert!(*open, "the gate stayed closed");
        }

        pub(crate) fn wait_entered(&self, count: usize) {
            let (entered, timeout) = self
                .changed
                .wait_timeout_while(
                    self.entered.lock().unwrap(),
                    Duration::from_secs(3),
                    |entered| *entered < count,
                )
                .unwrap();
            assert!(
                !timeout.timed_out(),
                "{} workers reached the gate",
                *entered
            );
        }

        pub(crate) fn release(&self) {
            *self.open.lock().unwrap() = true;
            self.changed.notify_all();
        }
    }

    struct Gated(RecordingSink, Arc<Gate>);

    impl Sink for Gated {
        fn begin(&mut self, format: Format) {
            self.0.begin(format);
        }

        fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
            self.0.write(pcm, cancel)
        }

        fn drain(&mut self, cancel: &AtomicBool) -> bool {
            self.0.drain(cancel)
        }

        fn discard(&mut self) {
            self.0.discard();
            self.1.enter();
        }
    }

    fn gated(addr: SocketAddr) -> (Harness, Arc<Gate>) {
        let gate = Arc::new(Gate::default());
        let inner = Arc::clone(&gate);
        let h = harness_over(addr, move |sink| Box::new(Gated(sink, inner)));
        (h, gate)
    }

    pub(crate) fn wait_quiet(player: &Player) {
        let started = Instant::now();
        while !player.quiet() {
            assert!(started.elapsed() < Duration::from_secs(3), "not quiet");
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn short_pace() -> Pace {
        Pace {
            settle: Duration::from_millis(40),
            pause: Duration::from_secs(5),
            hold: Duration::from_secs(5),
            retry: Duration::from_millis(20),
            repeat: Duration::from_secs(1),
            preroll: Duration::from_millis(30),
            lifetime: Duration::from_secs(3600),
            rejoin: Duration::ZERO,
            listened: Duration::from_millis(200),
            revive: Duration::ZERO,
            spare: Duration::from_secs(2),
        }
    }

    pub(crate) fn short_desk(engaged: Box<dyn Fn() -> bool + Send + Sync>) -> Desk {
        Desk {
            origins: Vec::new(),
            limits: quick(),
            pace: short_pace(),
            engaged,
        }
    }

    pub(crate) fn wait_media_idle(player: &Player) {
        let started = Instant::now();
        loop {
            let ended = {
                let state = player.shared.lock();
                state.deck.activity().is_none() && !state.deck.sounding
            };
            if ended
                && player.shared.workers.load(Ordering::SeqCst) == 0
                && player.shared.output.activity() == Activity::Idle
            {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "media did not end"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    struct Harness {
        player: Player,
        output: Arc<Output>,
        listening: Arc<AtomicBool>,
        record: Arc<Mutex<Record>>,
        first_block: mpsc::Receiver<()>,
    }

    fn harness(addr: SocketAddr) -> Harness {
        harness_over(addr, |sink| Box::new(sink))
    }

    fn harness_over(addr: SocketAddr, wrap: impl FnOnce(RecordingSink) -> Device) -> Harness {
        let record = Arc::new(Mutex::new(Record::default()));
        let (sender, first_block) = mpsc::channel();
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let listening = Arc::new(AtomicBool::new(false));
        let open = Arc::clone(&listening);
        let engaged = Arc::clone(&listening);
        let player = Player::new(
            vec![origin(addr)],
            quick(),
            wrap(RecordingSink(Arc::clone(&record), sender)),
            Arc::clone(&output),
            Box::new(move || open.load(Ordering::SeqCst)),
        )
        .with_desk(short_desk(Box::new(move || engaged.load(Ordering::SeqCst))));
        Harness {
            player,
            output,
            listening,
            record,
            first_block,
        }
    }

    impl Harness {
        fn samples(&self) -> Vec<i16> {
            samples(&self.record.lock().unwrap().stream)
        }

        fn plain(&self) {
            self.record.lock().unwrap().plain = true;
        }

        fn wait_playing(&self) {
            let started = Instant::now();
            while !self.output.playing() {
                assert!(started.elapsed() < Duration::from_secs(2), "not playing");
                thread::sleep(Duration::from_millis(1));
            }
        }

        fn wait_for(&self, count: usize) -> Vec<i16> {
            let started = Instant::now();
            loop {
                let samples = self.samples();
                if samples.len() >= count {
                    return samples;
                }
                assert!(started.elapsed() < Duration::from_secs(2), "no samples");
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn samples(bytes: &[u8]) -> Vec<i16> {
        let pairs = bytes.as_chunks::<2>().0;
        pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect()
    }

    pub(crate) fn constant(value: i16, count: usize) -> Vec<u8> {
        value.to_le_bytes().repeat(count)
    }

    pub(crate) fn url(addr: SocketAddr) -> String {
        format!("http://{addr}/announce/x.wav?token=t")
    }

    fn settle(player: &Player) -> Report {
        let started = Instant::now();
        loop {
            let idle = player.shared.lock().current.is_none();
            if idle && player.shared.workers.load(Ordering::SeqCst) == 0 {
                assert!(!player.shared.output.playing());
                return player.shared.lock().last.take().expect("no report");
            }
            assert!(started.elapsed() < Duration::from_secs(3), "did not settle");
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub(super) fn chunked(stream: &mut std::net::TcpStream, bytes: &[u8]) {
        let _ = write!(stream, "{:x}\r\n", bytes.len());
        let _ = stream.write_all(bytes);
        let _ = stream.write_all(b"\r\n");
    }

    #[test]
    fn cue_is_short_and_local() {
        let cue = cue();
        let seconds = cue.len() as f64 / 2.0 / f64::from(CUE_FORMAT.rate);
        assert!((0.15..0.2).contains(&seconds), "{seconds}");
        let peak = cue
            .chunks(2)
            .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
            .max()
            .unwrap();
        assert!(peak > 7000 && peak <= 8192, "{peak}");
        assert!(i16::from_le_bytes([cue[0], cue[1]]).unsigned_abs() < 100);
    }

    #[test]
    fn first_block_before_the_whole_file() {
        let audio = pcm(48_000);
        let (go, wait) = mpsc::channel::<()>();
        let sent = audio.clone();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
            chunked(&mut s, &header(16_000, 1, None));
            chunked(&mut s, &sent[..BLOCK_BYTES]);
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
            for piece in sent[BLOCK_BYTES..].chunks(1000) {
                chunked(&mut s, piece);
            }
            let _ = s.write_all(b"0\r\n\r\n");
        });
        let h = harness(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(h.output.playing());
        let started = Instant::now();
        while h.record.lock().unwrap().stream.len() < BLOCK_BYTES {
            assert!(started.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(2));
        }
        thread::sleep(Duration::from_millis(50));
        assert_eq!(h.record.lock().unwrap().stream, audio[..BLOCK_BYTES]);
        assert!(h.player.shared.lock().last.is_none());
        go.send(()).unwrap();
        let report = settle(&h.player);
        assert_eq!(report.outcome, Outcome::Finished);
        assert_eq!(report.frames, 24_000);
        assert!(report.cue <= report.response.unwrap());
        assert!(report.response.unwrap() <= report.first_block.unwrap());
        let record = h.record.lock().unwrap();
        assert_eq!(record.stream, audio);
        assert_eq!(record.cue_bytes, cue().len());
        assert_eq!(
            record.formats,
            [
                CUE_FORMAT,
                Format {
                    rate: 16_000,
                    channels: 1
                }
            ]
        );
        assert!(record.largest_block <= BLOCK_BYTES);
        let request = script.handle.join().unwrap().unwrap();
        assert!(request.starts_with("GET /announce/x.wav?token=t HTTP/1.1"));
    }

    #[test]
    fn response_time_is_kept_apart_from_decoding() {
        let script = serve(|mut s| {
            thread::sleep(Duration::from_millis(250));
            let mut body = header(48_000, 1, Some(9600));
            body.extend_from_slice(&pcm(9600));
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(&body);
        });
        let h = harness(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        let report = settle(&h.player);
        assert_eq!(report.outcome, Outcome::Finished);
        let response = report.response.unwrap();
        assert!(response >= Duration::from_millis(250), "{response:?}");
        assert!(report.cue < Duration::from_millis(50), "{:?}", report.cue);
        let decode = report.first_block.unwrap() - response;
        assert!(decode < Duration::from_millis(50), "{decode:?}");
    }

    #[test]
    fn speech_may_start_later_than_the_stall_limit() {
        let script = serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            thread::sleep(Duration::from_millis(700));
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(960));
        });
        let mut h = harness(script.addr);
        h.player.limits.response = Duration::from_secs(2);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        assert_eq!(settle(&h.player).outcome, Outcome::Finished);
    }

    #[test]
    fn a_stop_ends_the_wait_for_the_first_sound() {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = release.recv_timeout(Duration::from_secs(5));
        });
        let mut h = harness(script.addr);
        h.player.limits.response = Duration::from_secs(5);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        thread::sleep(Duration::from_millis(700));
        assert!(!h.player.quiet());
        h.player.stop();
        assert_eq!(settle(&h.player).outcome, Outcome::Stopped);
        drop(hold);
    }

    #[test]
    fn a_closed_player_goes_quiet_and_stays_quiet() {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(8000));
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let h = harness(script.addr);
        let url = url(script.addr);
        h.player.announce(&url, Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        h.player.close();
        assert!(!h.output.playing());
        assert_eq!(settle(&h.player).outcome, Outcome::Stopped);
        drop(hold);
        for _ in 0..3 {
            assert_eq!(
                h.player.announce(&url, Order::now()),
                Err("the agent is stopping".into())
            );
            assert!(!h.output.playing());
            assert!(h.player.shared.lock().current.is_none());
            assert_eq!(h.player.shared.workers.load(Ordering::SeqCst), 0);
        }
        h.player.close();
        h.player.interrupt();
    }

    #[test]
    fn stop_and_replace_interrupt_quickly() {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(8000));
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let h = harness(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        h.player.stop();
        assert!(!h.output.playing());
        let report = loop {
            if let Some(report) = h.player.shared.lock().last.take() {
                break report;
            }
            assert!(started.elapsed() < Duration::from_secs(2), "no report");
            thread::sleep(Duration::from_millis(2));
        };
        assert!(started.elapsed() < Duration::from_millis(200));
        assert_eq!(report.outcome, Outcome::Stopped);
        drop(hold);

        let (hold, release) = mpsc::channel::<()>();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            read_request(&mut first);
            let _ = first.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = first.write_all(&header(48_000, 1, None));
            let _ = first.write_all(&pcm(8000));
            let (mut second, _) = listener.accept().unwrap();
            read_request(&mut second);
            let _ = second.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = second.write_all(&header(8_000, 2, None));
            let _ = second.write_all(&pcm(400));
            drop(second);
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let h = harness(addr);
        h.player.announce(&url(addr), Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        h.player.announce(&url(addr), Order::now()).unwrap();
        let report = settle(&h.player);
        assert_eq!(report.outcome, Outcome::Finished);
        assert_eq!(report.frames, 100);
        drop(hold);
        server.join().unwrap();
    }

    #[test]
    fn errors_end_idle_and_the_next_announcement_plays() {
        let failures: [(&[u8], &str); 4] = [
            (b"HTTP/1.1 404 Not Found\r\n\r\n", "HTTP status 404"),
            (
                b"HTTP/1.1 302 Found\r\nLocation: /announce/y.wav\r\n\r\n",
                "redirect refused",
            ),
            (
                b"HTTP/1.1 200 OK\r\n\r\nID3\x04\0\0\0\0\0\0\0\0\0\0",
                "not a WAV stream",
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nRIFF",
                "WAV header truncated",
            ),
        ];
        for (response, reason) in failures {
            let script = serve(move |mut s| {
                let _ = s.write_all(response);
            });
            let h = harness(script.addr);
            h.player.announce(&url(script.addr), Order::now()).unwrap();
            assert_eq!(settle(&h.player).outcome, Outcome::Failed(reason.into()));
            let next = serve(|mut s| {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                let _ = s.write_all(&header(48_000, 1, None));
                let _ = s.write_all(&pcm(960));
            });
            let h = harness(next.addr);
            h.player.announce(&url(next.addr), Order::now()).unwrap();
            assert_eq!(settle(&h.player).outcome, Outcome::Finished);
        }
        let script = serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2000\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(960));
        });
        let h = harness(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        let report = settle(&h.player);
        assert_eq!(report.outcome, Outcome::Failed("stream ended early".into()));
        assert_eq!(report.frames, 480);
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(960));
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        let h = harness(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        assert_eq!(
            settle(&h.player).outcome,
            Outcome::Failed("stream stalled".into())
        );
        drop(hold);
    }

    #[test]
    fn refused_sources_open_no_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let h = harness(addr);
        for bad in [
            format!("http://{addr}/elsewhere/x.wav"),
            format!("http://127.0.0.1:{}/announce/x.wav", addr.port() + 1),
            format!("http://{addr}/announce/../x.wav"),
            "https://example.com/announce/x.wav".to_string(),
        ] {
            assert_eq!(
                h.player.announce(&bad, Order::now()),
                Err("source not approved".into())
            );
        }
        thread::sleep(Duration::from_millis(50));
        assert!(listener.accept().is_err());
        assert!(!h.output.playing());
        assert!(h.player.shared.lock().last.is_none());
    }

    #[test]
    fn a_refused_message_never_takes_the_place_of_the_alarm() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let h = harness(listener.local_addr().unwrap());
        let held: Vec<_> = (0..MAX_WORKERS)
            .map(|_| h.player.worker(MAX_WORKERS).unwrap())
            .collect();
        let over = AtomicBool::new(false);
        thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while !over.load(Ordering::SeqCst) {
                        drop(h.player.worker(MAX_WORKERS));
                    }
                });
            }
            let refused = (0..200_000)
                .filter(|_| h.player.worker(MAX_WORKERS + 1).is_err())
                .count();
            over.store(true, Ordering::SeqCst);
            assert_eq!(refused, 0, "the alarm got no worker");
        });
        drop(held);
    }

    #[test]
    fn worker_count_is_bounded() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let source = url(listener.local_addr().unwrap());
        let h = harness(listener.local_addr().unwrap());
        let held: Vec<_> = (0..MAX_WORKERS)
            .map(|_| h.player.worker(MAX_WORKERS).unwrap())
            .collect();
        assert!(h.player.worker(MAX_WORKERS).is_err());
        let spoken: Vec<_> = (0..20)
            .map(|_| {
                let ticket = ticket();
                h.player.announce(&source, Order::now()).unwrap();
                h.player
                    .speak(&[&source], Order::now(), ticket.completion())
                    .unwrap();
                ticket
            })
            .collect();
        assert_eq!(h.player.shared.workers.load(Ordering::SeqCst), MAX_WORKERS);
        assert!(h.player.shared.handles().is_empty());
        let (newest, dropped) = spoken.split_last().unwrap();
        assert!(dropped.iter().all(|ticket| ticket.played() == Some(false)));
        assert_eq!(newest.played(), None);
        assert!(listener.accept().is_err());
        drop(held);
        assert!(!played(newest));
        h.player.announce(&source, Order::now()).unwrap();
        h.player.stop();
        assert_eq!(settle(&h.player).outcome, Outcome::Stopped);
    }

    #[test]
    fn software_sink_paces_to_the_stream_clock() {
        let mut sink = SoftwareSink::new(Duration::from_millis(50));
        let cancel = AtomicBool::new(false);
        sink.begin(Format {
            rate: 8_000,
            channels: 1,
        });
        let started = Instant::now();
        assert!(sink.write(&[0; 1600], &cancel));
        let first = started.elapsed();
        assert!(
            first >= Duration::from_millis(45) && first < Duration::from_millis(80),
            "{first:?}"
        );
        assert!(sink.write(&[0; 1600], &cancel));
        let lead = started.elapsed();
        assert!(
            lead >= Duration::from_millis(140) && lead < Duration::from_millis(200),
            "{lead:?}"
        );
        assert!(sink.drain(&cancel));
        let all = started.elapsed();
        assert!(
            all >= Duration::from_millis(200) && all < Duration::from_millis(260),
            "{all:?}"
        );
        cancel.store(true, Ordering::SeqCst);
        let started = Instant::now();
        assert!(!sink.write(&[0; 16_000], &cancel));
        assert!(started.elapsed() < Duration::from_millis(20));
    }

    pub(crate) fn held(source: Vec<u8>) -> (crate::http_source::tests::Script, mpsc::Sender<()>) {
        let (hold, release) = mpsc::channel::<()>();
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            for piece in source.chunks(4800) {
                let _ = s.write_all(piece);
                thread::sleep(Duration::from_millis(10));
            }
            let _ = release.recv_timeout(Duration::from_secs(3));
        });
        (script, hold)
    }

    #[test]
    fn the_volume_scales_the_decoded_samples() {
        let audio = pcm(9600);
        for (percent, muted) in [
            (100, false),
            (50, false),
            (25, false),
            (0, false),
            (80, true),
        ] {
            let body = audio.clone();
            let script = serve(move |mut s| {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                let _ = s.write_all(&header(48_000, 1, None));
                let _ = s.write_all(&body);
            });
            let h = harness(script.addr);
            h.output.change("test", |_| Level { percent, muted });
            h.player.announce(&url(script.addr), Order::now()).unwrap();
            assert_eq!(settle(&h.player).outcome, Outcome::Finished);
            let gain = if muted {
                0
            } else {
                i64::from(percent) * 65_536 / 100
            };
            let expected: Vec<_> = samples(&audio)
                .iter()
                .map(|sample| (i64::from(*sample) * gain / 65_536) as i16)
                .collect();
            assert!(h.samples() == expected, "{percent} {muted}");
        }
    }

    #[test]
    fn the_volume_and_the_mute_change_a_running_announcement() {
        let (script, hold) = held(constant(10_000, 48_000));
        let h = harness(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        assert_eq!(h.wait_for(2400)[..2400], [10_000; 2400]);
        h.output.set_percent(50, "test");
        let count = h.samples().len();
        let lowered = h.wait_for(count + 4800);
        let ramp = lowered.iter().position(|s| *s < 10_000).unwrap();
        assert!(lowered[ramp..].is_sorted_by(|a, b| a >= b));
        assert!(lowered[ramp + 960..].iter().all(|s| *s == 5_000));
        h.output.set_muted(true, "test");
        let count = h.samples().len();
        let muted = h.wait_for(count + 4800);
        let silent = muted.iter().position(|s| *s == 0).unwrap();
        assert!(silent <= count + 240);
        assert_eq!(muted[silent - 1], 5_000);
        assert!(muted[silent..].iter().all(|s| *s == 0));
        assert!(h.output.playing());
        h.output.set_muted(false, "test");
        let count = h.samples().len();
        assert_eq!(h.wait_for(count + 4800).last(), Some(&5_000));
        h.player.stop();
        assert_eq!(settle(&h.player).outcome, Outcome::Stopped);
        drop(hold);
    }

    #[test]
    fn an_open_voice_input_keeps_announcements_out() {
        let (script, hold) = held(constant(10_000, 48_000));
        let h = harness(script.addr);
        h.listening.store(true, Ordering::SeqCst);
        assert_eq!(
            h.player.announce(&url(script.addr), Order::now()),
            Err("the voice input is open".into())
        );
        assert!(!h.output.playing());
        assert!(h.record.lock().unwrap().formats.is_empty());
        h.listening.store(false, Ordering::SeqCst);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(h.player.playing());
        h.player.interrupt();
        assert!(!h.output.playing() && !h.player.playing());
        let count = h.samples().len();
        assert_eq!(settle(&h.player).outcome, Outcome::Interrupted);
        assert!(h.samples().len() <= count + 240);
        assert_eq!(h.record.lock().unwrap().discards, 1);
        drop(hold);
    }

    #[test]
    fn a_cancelled_worker_keeps_the_player_busy_until_it_has_released_the_sink() {
        let (script, hold) = held(constant(10_000, 48_000));
        let (h, gate) = gated(script.addr);
        assert!(h.player.quiet());
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(h.player.playing() && !h.player.quiet());
        h.player.interrupt();
        gate.wait_entered(1);
        assert!(!h.player.playing() && !h.output.playing());
        assert!(!h.player.quiet());
        assert!(h.player.shared.sink.try_lock().is_err());
        gate.release();
        wait_quiet(&h.player);
        assert!(h.player.shared.sink.try_lock().is_ok());
        assert_eq!(settle(&h.player).outcome, Outcome::Interrupted);
        assert_eq!(h.record.lock().unwrap().discards, 1);
        drop(hold);
    }

    #[test]
    fn a_replaced_worker_and_its_successor_are_both_waited_for() {
        let (script, hold) = held(constant(10_000, 48_000));
        let (h, gate) = gated(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        gate.wait_entered(1);
        assert!(h.player.playing());
        assert!(!h.player.quiet());
        assert_eq!(h.player.shared.workers.load(Ordering::SeqCst), 2);
        h.player.interrupt();
        assert!(!h.player.playing());
        assert!(!h.player.quiet());
        gate.release();
        wait_quiet(&h.player);
        assert_eq!(h.player.shared.workers.load(Ordering::SeqCst), 0);
        assert!(h.player.shared.sink.try_lock().is_ok());
        drop(hold);
    }

    fn dead_origin() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    }

    #[test]
    fn an_open_player_is_never_reported_closed() {
        let h = harness(dead_origin());
        assert!(
            !h.player
                .wait_closed(Instant::now() + Duration::from_secs(1))
        );
        h.player.close();
        assert!(h.player.wait_closed(Instant::now()));
    }

    #[test]
    fn closing_waits_for_the_finished_workers_to_be_joined() {
        let script = wav(pcm(960));
        let h = harness(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        h.player.close();
        assert!(
            h.player
                .wait_closed(Instant::now() + Duration::from_secs(3))
        );
        assert!(h.player.shared.handles().is_empty());
        assert_eq!(h.player.shared.workers.load(Ordering::SeqCst), 0);
        assert!(h.player.quiet() && !h.output.playing());
        assert!(h.player.announce(&url(script.addr), Order::now()).is_err());
        assert!(h.player.shared.handles().is_empty());
    }

    #[test]
    fn closing_with_a_running_task_gives_up_at_the_deadline_and_then_joins_it() {
        let (script, hold) = held(constant(10_000, 48_000));
        let (h, gate) = gated(script.addr);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        h.player.close();
        gate.wait_entered(1);
        let started = Instant::now();
        assert!(!h.player.wait_closed(started + Duration::from_millis(100)));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(h.player.shared.handles().len(), 1);
        assert!(!h.player.quiet());
        assert!(h.player.shared.sink.try_lock().is_err());
        gate.release();
        assert!(
            h.player
                .wait_closed(Instant::now() + Duration::from_secs(3))
        );
        assert!(h.player.shared.handles().is_empty());
        assert!(h.player.shared.sink.try_lock().is_ok());
        assert_eq!(h.record.lock().unwrap().discards, 1);
        drop(hold);
    }

    #[test]
    fn the_handles_of_finished_workers_do_not_pile_up() {
        let addr = dead_origin();
        let h = harness(addr);
        for _ in 0..20 {
            h.player.announce(&url(addr), Order::now()).unwrap();
            wait_quiet(&h.player);
            assert!(h.player.shared.handles().len() <= MAX_WORKERS);
        }
        h.player.close();
        assert!(
            h.player
                .wait_closed(Instant::now() + Duration::from_secs(3))
        );
        assert!(h.player.shared.handles().is_empty());
    }

    #[test]
    fn a_player_that_never_played_or_has_finished_is_quiet() {
        let script = wav(pcm(960));
        let h = harness(script.addr);
        assert!(h.player.quiet());
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        assert!(!h.player.quiet());
        settle(&h.player);
        assert!(h.player.quiet() && !h.player.playing());
        h.player.close();
        assert!(h.player.quiet());
    }

    #[test]
    fn a_discarded_or_late_stream_starts_a_new_clock() {
        let mut sink = SoftwareSink::new(Duration::from_millis(500));
        let cancel = AtomicBool::new(false);
        let format = Format {
            rate: 8_000,
            channels: 1,
        };
        sink.begin(format);
        assert!(sink.write(&[0; 6400], &cancel));
        sink.discard();
        sink.begin(format);
        let started = Instant::now();
        assert!(sink.write(&[0; 320], &cancel) && sink.drain(&cancel));
        assert!(started.elapsed() < Duration::from_millis(100));
        thread::sleep(Duration::from_millis(60));
        let started = Instant::now();
        assert!(sink.write(&[0; 1600], &cancel) && sink.drain(&cancel));
        assert!(started.elapsed() >= Duration::from_millis(95));
    }

    #[test]
    fn the_capture_holds_what_the_output_gets() {
        let path = std::env::temp_dir().join(format!("opendot-capture-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let sink = SoftwareSink::new(Duration::ZERO);
        let mut capture = Capture::create(sink, &path).unwrap();
        assert!(Capture::create(SoftwareSink::default(), &path).is_err());
        let cancel = AtomicBool::new(false);
        capture.begin(CUE_FORMAT);
        assert!(capture.write(&pcm(480), &cancel) && capture.drain(&cancel));
        assert_eq!(std::fs::read(&path).unwrap(), pcm(480));
        capture.written = MAX_CAPTURE_BYTES;
        assert!(capture.write(&pcm(480), &cancel) && capture.file.is_none());
        assert_eq!(std::fs::read(&path).unwrap(), pcm(480));
        std::fs::remove_file(&path).unwrap();
    }

    pub(crate) fn ticket() -> Arc<Ticket> {
        let (_, waker) = std::os::unix::net::UnixStream::pair().unwrap();
        Ticket::new(Arc::new(waker))
    }

    fn played(ticket: &Ticket) -> bool {
        let started = Instant::now();
        loop {
            if let Some(played) = ticket.played() {
                return played;
            }
            assert!(started.elapsed() < Duration::from_secs(3), "not settled");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn wav(script_audio: Vec<u8>) -> crate::http_source::tests::Script {
        serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&script_audio);
        })
    }

    #[test]
    fn speech_has_no_cue_and_settles_after_the_output_has_drained() {
        let audio = pcm(9600);
        let script = wav(audio.clone());
        let path = std::env::temp_dir().join(format!("opendot-speech-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let player = Player::new(
            vec![origin("127.0.0.1:1".parse().unwrap()), origin(script.addr)],
            quick(),
            Box::new(Capture::create(SoftwareSink::default(), &path).unwrap()),
            Arc::clone(&output),
            Box::new(|| true),
        );
        let ticket = ticket();
        let started = Instant::now();
        player
            .speak(&[&url(script.addr)], Order::now(), ticket.completion())
            .unwrap();
        assert!(played(&ticket));
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(!output.playing());
        assert_eq!(std::fs::read(&path).unwrap(), audio);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn speech_that_does_not_reach_its_end_settles_as_not_played() {
        let (script, hold) = held(constant(10_000, 48_000));
        let h = harness(script.addr);
        let ended = ticket();
        let id = h
            .player
            .speak(&[&url(script.addr)], Order::now(), ended.completion())
            .unwrap();
        h.wait_playing();
        h.player.hush(id + 1);
        assert!(h.output.playing());
        assert_eq!(ended.played(), None);
        h.player.hush(id);
        assert!(!h.output.playing());
        assert!(!played(&ended));
        assert_eq!(settle(&h.player).outcome, Outcome::Stopped);
        drop(hold);

        let (script, hold) = held(constant(10_000, 48_000));
        let h = harness(script.addr);
        let (first, second, refused) = (ticket(), ticket(), ticket());
        let source = url(script.addr);
        h.player
            .speak(&[&source], Order::now(), first.completion())
            .unwrap();
        h.wait_playing();
        let elsewhere = format!("http://{}/elsewhere/x.wav", script.addr);
        assert_eq!(
            h.player
                .speak(&[&elsewhere], Order::now(), refused.completion()),
            Err("source not approved".into())
        );
        assert!(!played(&refused));
        assert_eq!(first.played(), None);
        h.player
            .speak(&[&source], Order::now(), second.completion())
            .unwrap();
        assert!(!played(&first));
        assert!(!played(&second));
        drop(hold);
    }

    #[test]
    fn the_generation_counts_accepted_playback_and_first_blocks_and_keeps_it() {
        let addr = serve_all(pcm(4800));
        let h = harness(addr);
        let source = url(addr);
        let before = h.player.generation();
        let elsewhere = format!("http://{addr}/elsewhere/x.wav");
        assert!(h.player.announce(&elsewhere, Order::now()).is_err());
        assert!(h.player.play(&elsewhere, Order::now()).is_err());
        assert!(
            h.player
                .speak(&[&elsewhere], Order::now(), ticket().completion())
                .is_err()
        );
        assert_eq!(h.player.generation(), before);
        let spoken = ticket();
        h.player
            .speak(&[&source], Order::now(), spoken.completion())
            .unwrap();
        assert!(played(&spoken));
        wait_quiet(&h.player);
        assert!(!h.player.playing() && h.player.quiet());
        assert_eq!(h.player.generation(), before + 2);
        h.player.play(&source, Order::now()).unwrap();
        wait_media_idle(&h.player);
        assert!(!h.player.playing());
        assert_eq!(h.player.generation(), before + 3);
        h.player.announce(&source, Order::now()).unwrap();
        wait_quiet(&h.player);
        assert_eq!(h.player.generation(), before + 5);
        h.player.interrupt();
        h.player.hush(0);
        assert_eq!(h.player.generation(), before + 5);
    }

    #[test]
    fn a_replacing_job_is_counted_while_the_first_one_plays() {
        let (script, hold) = held(constant(10_000, 48_000));
        let h = harness(script.addr);
        let before = h.player.generation();
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(h.player.generation(), before + 2);
        h.player.stop();
        assert_eq!(h.player.generation(), before + 2);
        assert_eq!(settle(&h.player).outcome, Outcome::Stopped);
        h.player.announce(&url(script.addr), Order::now()).unwrap();
        assert_eq!(h.player.generation(), before + 3);
        drop(hold);
    }

    #[test]
    fn dl2_gets_the_cue_and_the_speech_as_96_khz_dual_mono() {
        let audio = constant(8_000, 1_600);
        let script = serve(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(16_000, 1, None));
            let _ = s.write_all(&audio);
        });
        let path = std::env::temp_dir().join(format!("opendot-dl2-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let capture = Capture::create(SoftwareSink::default(), &path).unwrap();
        let player = Player::new(
            vec![origin(script.addr)],
            quick(),
            Box::new(crate::dl2::Dl2::new(capture, Arc::clone(&output))),
            Arc::clone(&output),
            Box::new(|| false),
        );
        player.announce(&url(script.addr), Order::now()).unwrap();
        assert_eq!(settle(&player).outcome, Outcome::Finished);
        let played = samples(&std::fs::read(&path).unwrap());
        std::fs::remove_file(&path).unwrap();
        let (cue_frames, speech_frames) = (cue().len() / 2 * 2, 1_600 * 6);
        assert_eq!(played.len(), 2 * (cue_frames + speech_frames));
        assert!(
            played
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| frame[0] == frame[1])
        );
        let (tones, speech) = played.split_at(2 * cue_frames);
        let peak = f64::from(tones.iter().map(|s| s.abs()).max().unwrap());
        let loud = CUE_AMPLITUDE * f64::from(i16::MAX);
        assert!(peak > loud * 0.9 && peak <= loud * 1.05, "{peak}");
        assert!(
            speech[2_000..speech.len() - 2_000]
                .iter()
                .all(|s| (s - 8_000).abs() <= 1)
        );
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Mark {
        Begin(Format),
        Write(usize, i16),
        Drain,
        Discard,
    }

    #[derive(Default)]
    struct Tape(Mutex<Vec<(Instant, Mark)>>);

    impl Tape {
        fn marks(&self) -> Vec<(Instant, Mark)> {
            self.0.lock().unwrap().clone()
        }

        fn begins(&self) -> Vec<Format> {
            self.marks()
                .into_iter()
                .filter_map(|(_, mark)| match mark {
                    Mark::Begin(format) => Some(format),
                    _ => None,
                })
                .collect()
        }

        fn count(&self, wanted: &Mark) -> usize {
            self.marks()
                .iter()
                .filter(|(_, mark)| mark == wanted)
                .count()
        }

        fn wait_for_begins(&self, count: usize) {
            let started = Instant::now();
            while self.begins().len() < count {
                assert!(
                    started.elapsed() < Duration::from_secs(4),
                    "{:?}",
                    self.begins()
                );
                thread::sleep(Duration::from_millis(2));
            }
        }

        fn written_since(&self, begin: usize) -> Vec<(Instant, i16)> {
            let mut seen = 0;
            let mut out = Vec::new();
            for (at, mark) in self.marks() {
                match mark {
                    Mark::Begin(_) => seen += 1,
                    Mark::Write(_, first) if seen > begin => out.push((at, first)),
                    _ => {}
                }
            }
            out
        }

        fn at_begin(&self, number: usize) -> Instant {
            let mut seen = 0;
            for (at, mark) in self.marks() {
                if matches!(mark, Mark::Begin(_)) {
                    seen += 1;
                    if seen == number {
                        return at;
                    }
                }
            }
            panic!("no begin number {number}");
        }

        fn last_before_begin(&self, number: usize) -> Instant {
            let mut seen = 0;
            let mut last = None;
            for (at, mark) in self.marks() {
                if matches!(mark, Mark::Begin(_)) {
                    seen += 1;
                    if seen == number {
                        return last.expect("nothing before");
                    }
                }
                last = Some(at);
            }
            panic!("no begin number {number}");
        }
    }

    struct Taped(RecordingSink, Arc<Tape>);

    impl Taped {
        fn mark(&self, mark: Mark) {
            self.1.0.lock().unwrap().push((Instant::now(), mark));
        }
    }

    impl Sink for Taped {
        fn begin(&mut self, format: Format) {
            self.mark(Mark::Begin(format));
            self.0.begin(format);
        }

        fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
            let first = pcm
                .get(..2)
                .map_or(0, |pair| i16::from_le_bytes([pair[0], pair[1]]));
            self.mark(Mark::Write(pcm.len(), first));
            self.0.write(pcm, cancel)
        }

        fn drain(&mut self, cancel: &AtomicBool) -> bool {
            self.mark(Mark::Drain);
            self.0.drain(cancel)
        }

        fn discard(&mut self) {
            self.mark(Mark::Discard);
            self.0.discard();
        }
    }

    fn taped(addr: SocketAddr) -> (Harness, Arc<Tape>) {
        let tape = Arc::new(Tape::default());
        let inner = Arc::clone(&tape);
        let h = harness_over(addr, move |sink| Box::new(Taped(sink, inner)));
        (h, tape)
    }

    const MEDIA_LEVEL: i16 = 10_000;
    const SPOKEN_LEVEL: i16 = 3_000;

    fn serve_twice(
        first: impl FnOnce(std::net::TcpStream) + Send + 'static,
        second: impl FnOnce(std::net::TcpStream) + Send + 'static,
    ) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        thread::spawn(move || {
            let started = Instant::now();
            let mut respond: Vec<Box<dyn FnOnce(std::net::TcpStream) + Send>> =
                vec![Box::new(second), Box::new(first)];
            while let Some(next) = respond.pop() {
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(_) if started.elapsed() < Duration::from_secs(8) => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => return,
                    }
                };
                stream.set_nonblocking(false).unwrap();
                read_request(&mut stream);
                thread::spawn(move || next(stream));
            }
        });
        addr
    }

    fn live(mut stream: std::net::TcpStream) {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(48_000, 1, None));
        for _ in 0..500 {
            if stream.write_all(&constant(MEDIA_LEVEL, 2400)).is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn spoken(mut stream: std::net::TcpStream) {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(8_000, 2, None));
        let _ = stream.write_all(&constant(SPOKEN_LEVEL, 400));
    }

    fn announced(mut stream: std::net::TcpStream) {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let _ = stream.write_all(&header(48_000, 1, None));
        let _ = stream.write_all(&constant(SPOKEN_LEVEL, 4800));
    }

    fn serve_all(audio: Vec<u8>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(8) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let audio = audio.clone();
                        thread::spawn(move || {
                            stream.set_nonblocking(false).unwrap();
                            read_request(&mut stream);
                            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                            let _ = stream.write_all(&header(48_000, 1, None));
                            let _ = stream.write_all(&audio);
                        });
                    }
                    Err(_) => thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        addr
    }

    fn wait_report(player: &Player) -> Report {
        let started = Instant::now();
        loop {
            {
                let mut state = player.shared.lock();
                if state.current.is_none()
                    && player.shared.workers.load(Ordering::SeqCst) == 0
                    && state.last.is_some()
                {
                    return state.last.take().unwrap();
                }
            }
            assert!(started.elapsed() < Duration::from_secs(4), "no report");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_timer_sound_plays_whole_and_follows_the_volume() {
        for percent in [100, 50] {
            let h = harness(dead_origin());
            h.plain();
            h.output.set_percent(percent, "test");
            let started = h.player.chime(Sound::Finished(9), false, false).unwrap();
            assert!(h.player.playing());
            let report = settle(&h.player);
            assert_eq!(report.outcome, Outcome::Finished);
            assert_eq!(report.format, Some(chime::FORMAT));
            assert!((report.seconds - started.length.as_secs_f64()).abs() < 1e-3);
            let whole = chime::samples(Sound::Finished(9));
            assert_eq!(report.frames, whole.len() as u64);
            let played = h.samples();
            assert_eq!(played.len(), whole.len());
            assert!(
                played
                    .iter()
                    .all(|s| s.unsigned_abs() <= chime::CEILING as u16)
            );
            let record = h.record.lock().unwrap();
            assert_eq!(record.formats, [chime::FORMAT]);
            assert!(record.largest_block <= CHIME_BLOCK);
            let peak = |samples: &[i16]| samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            if percent == 100 {
                assert_eq!(played, whole);
            } else {
                assert!(peak(&played) < peak(&whole));
            }
        }
    }

    #[test]
    fn a_muted_output_plays_a_timer_sound_as_silence() {
        let h = harness(dead_origin());
        h.plain();
        h.output.set_muted(true, "test");
        h.player.chime(Sound::Finished(9), true, false).unwrap();
        assert_eq!(settle(&h.player).outcome, Outcome::Finished);
        assert!(h.samples().iter().all(|sample| *sample == 0));
    }

    #[test]
    fn a_timer_sound_never_plays_into_an_open_voice_input() {
        let h = harness(dead_origin());
        h.listening.store(true, Ordering::SeqCst);
        for insist in [false, true] {
            assert_eq!(
                h.player
                    .chime(Sound::Finished(0), insist, false)
                    .map_err(|refusal| refusal.reason),
                Err("the voice input is open".into())
            );
        }
        assert!(!h.player.playing());
        assert!(h.record.lock().unwrap().formats.is_empty());
    }

    #[test]
    fn a_finished_timer_waits_for_speech_until_it_insists() {
        let (script, hold) = held(constant(10_000, 48_000));
        let h = harness(script.addr);
        h.plain();
        let spoken = ticket();
        h.player
            .speak(&[&url(script.addr)], Order::now(), spoken.completion())
            .unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            h.player
                .chime(Sound::Finished(0), false, false)
                .map_err(|refusal| refusal.reason),
            Err("the output is in use".into())
        );
        assert_eq!(spoken.played(), None);
        h.player.chime(Sound::Finished(0), true, false).unwrap();
        assert!(!played(&spoken));
        assert_eq!(settle(&h.player).outcome, Outcome::Finished);
        drop(hold);
    }

    #[test]
    fn silence_ends_the_timer_sound_and_nothing_else() {
        let (script, hold) = held(constant(10_000, 48_000));
        let h = harness(script.addr);
        h.plain();
        let sound = h.player.chime(Sound::Finished(9), false, false).unwrap();
        h.first_block.recv_timeout(Duration::from_secs(2)).unwrap();
        h.player.silence(sound.id + 1);
        assert!(h.player.playing());
        h.player.silence(sound.id);
        assert!(!h.player.playing());
        settle(&h.player);
        h.player.play(&url(script.addr), Order::now()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !h.player.playing() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(h.player.playing());
        h.player.silence(sound.id);
        thread::sleep(Duration::from_millis(50));
        assert!(h.player.playing());
        h.player.stop();
        wait_media_idle(&h.player);
        drop(hold);
    }

    #[test]
    fn a_closed_player_refuses_the_timer_sound() {
        let h = harness(dead_origin());
        h.player.close();
        assert!(h.player.chime(Sound::Finished(0), true, false).is_err());
    }

    #[test]
    fn plain_media_plays_without_a_cue() {
        let audio = pcm(9600);
        let script = wav(audio.clone());
        let h = harness(script.addr);
        h.plain();
        h.player.play(&url(script.addr), Order::now()).unwrap();
        wait_media_idle(&h.player);
        let record = h.record.lock().unwrap();
        assert_eq!(record.formats, [CUE_FORMAT]);
        assert_eq!(record.stream, audio);
        assert!(record.largest_block <= BLOCK_BYTES);
        assert_eq!(record.discards, 0);
        drop(record);
        assert!(h.player.shared.lock().last.is_none());
        assert_eq!(h.output.activity(), Activity::Idle);
        let request = script.handle.join().unwrap().unwrap();
        assert!(request.starts_with("GET /announce/x.wav?token=t HTTP/1.1"));
    }

    #[test]
    fn plain_media_meets_the_url_refusals_of_an_announcement() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let h = harness(addr);
        for bad in [
            format!("http://{addr}/elsewhere/x.wav"),
            format!("http://127.0.0.1:{}/announce/x.wav", addr.port() + 1),
            format!("http://{addr}/announce/../x.wav"),
            "https://example.com/announce/x.wav".to_string(),
        ] {
            assert_eq!(
                h.player.play(&bad, Order::now()),
                Err("source not approved".into())
            );
            assert_eq!(
                h.player.enqueue(&bad, Order::now()),
                Err("source not approved".into())
            );
        }
        thread::sleep(Duration::from_millis(100));
        assert!(listener.accept().is_err());
        assert_eq!(h.output.activity(), Activity::Idle);
        assert!(h.record.lock().unwrap().formats.is_empty());
        assert!(h.player.shared.lock().last.is_none());
    }

    #[test]
    fn plain_media_waits_while_the_voice_input_is_open_and_then_plays() {
        let audio = pcm(9600);
        let script = wav(audio.clone());
        let h = harness(script.addr);
        h.plain();
        h.listening.store(true, Ordering::SeqCst);
        h.player.play(&url(script.addr), Order::now()).unwrap();
        assert_eq!(h.output.activity(), Activity::Playing);
        thread::sleep(Duration::from_millis(250));
        assert!(h.record.lock().unwrap().formats.is_empty());
        assert_eq!(h.output.activity(), Activity::Playing);
        let released = Instant::now();
        h.listening.store(false, Ordering::SeqCst);
        h.wait_for(4800);
        assert!(released.elapsed() >= Duration::from_millis(40));
        wait_media_idle(&h.player);
        assert_eq!(h.record.lock().unwrap().stream, audio);
    }

    #[test]
    fn plain_media_waits_while_announcements_are_busy_and_then_plays() {
        let audio = pcm(9600);
        let script = wav(audio.clone());
        let h = harness(script.addr);
        h.plain();
        let held: Vec<_> = (0..MAX_WORKERS)
            .map(|_| h.player.worker(MAX_WORKERS).unwrap())
            .collect();
        h.player.play(&url(script.addr), Order::now()).unwrap();
        thread::sleep(Duration::from_millis(250));
        assert!(h.record.lock().unwrap().formats.is_empty());
        assert!(!h.player.quiet());
        let released = Instant::now();
        drop(held);
        h.wait_for(4800);
        assert!(released.elapsed() >= Duration::from_millis(40));
        wait_media_idle(&h.player);
        assert_eq!(h.record.lock().unwrap().stream, audio);
    }

    #[test]
    fn a_media_redirect_is_refused_and_ends_the_media_quietly() {
        let script = serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 302 Found\r\nLocation: /announce/y.wav\r\n\r\n");
        });
        let h = harness(script.addr);
        h.player.play(&url(script.addr), Order::now()).unwrap();
        wait_media_idle(&h.player);
        assert!(h.record.lock().unwrap().formats.is_empty());
        assert!(h.player.shared.lock().last.is_none());
        assert_eq!(h.output.activity(), Activity::Idle);
    }

    #[test]
    fn plain_media_follows_the_volume_and_the_stop() {
        let (script, hold) = held(constant(10_000, 48_000));
        let h = harness(script.addr);
        h.plain();
        h.player.play(&url(script.addr), Order::now()).unwrap();
        assert_eq!(h.wait_for(2400)[..2400], [10_000; 2400]);
        h.output.set_percent(50, "test");
        let count = h.samples().len();
        let lowered = h.wait_for(count + 4800);
        assert!(lowered[lowered.len() - 960..].iter().all(|s| *s == 5_000));
        h.output.set_muted(true, "test");
        let count = h.samples().len();
        let muted = h.wait_for(count + 4800);
        assert!(muted[muted.len() - 960..].iter().all(|s| *s == 0));
        assert_eq!(h.output.activity(), Activity::Playing);
        h.player.stop();
        assert_eq!(h.output.activity(), Activity::Idle);
        wait_media_idle(&h.player);
        assert_eq!(h.record.lock().unwrap().discards, 1);
        assert!(h.player.shared.lock().last.is_none());
        drop(hold);
    }

    #[test]
    fn plain_media_yields_to_the_voice_input_and_resumes_when_it_closes() {
        let addr = serve_twice(live, live);
        let (h, tape) = taped(addr);
        h.player.play(&url(addr), Order::now()).unwrap();
        tape.wait_for_begins(1);
        h.listening.store(true, Ordering::SeqCst);
        h.player.interrupt();
        let started = Instant::now();
        while tape.count(&Mark::Drain) == 0 {
            assert!(started.elapsed() < Duration::from_secs(2), "no yield");
            thread::sleep(Duration::from_millis(2));
        }
        thread::sleep(Duration::from_millis(100));
        let written = tape.marks().len();
        thread::sleep(Duration::from_millis(150));
        assert_eq!(tape.marks().len(), written);
        assert_eq!(h.output.activity(), Activity::Playing);
        assert_eq!(tape.count(&Mark::Discard), 0);
        assert_eq!(tape.begins().len(), 1);
        let last = tape.marks().last().unwrap().0;
        h.listening.store(false, Ordering::SeqCst);
        tape.wait_for_begins(2);
        assert!(tape.at_begin(2).duration_since(last) >= Duration::from_millis(40));
        let resumed = tape.written_since(1);
        let started = Instant::now();
        let mut resumed = resumed;
        while !resumed.iter().any(|(_, first)| *first == MEDIA_LEVEL) {
            assert!(started.elapsed() < Duration::from_secs(2), "no full level");
            thread::sleep(Duration::from_millis(5));
            resumed = tape.written_since(1);
        }
        assert!(resumed[0].1.abs() < MEDIA_LEVEL / 2, "{}", resumed[0].1);
        h.player.stop();
        wait_media_idle(&h.player);
        assert_eq!(h.output.activity(), Activity::Idle);
    }

    #[test]
    fn an_announcement_pauses_plain_media_and_it_resumes_after_the_settle() {
        let addr = serve_twice(live, spoken);
        let (h, tape) = taped(addr);
        h.player.play(&url(addr), Order::now()).unwrap();
        tape.wait_for_begins(1);
        h.player.announce(&url(addr), Order::now()).unwrap();
        let report = wait_report(&h.player);
        assert_eq!(report.outcome, Outcome::Finished);
        assert_eq!(report.frames, 200);
        assert!(report.cue > Duration::ZERO);
        let media = CUE_FORMAT;
        let speech = Format {
            rate: 8_000,
            channels: 2,
        };
        tape.wait_for_begins(4);
        assert_eq!(tape.begins(), [media, CUE_FORMAT, speech, media]);
        let ended = tape.last_before_begin(4);
        assert!(tape.at_begin(4).duration_since(ended) >= Duration::from_millis(40));
        assert_eq!(tape.count(&Mark::Discard), 0);
        assert_eq!(h.output.activity(), Activity::Playing);
        h.player.stop();
        wait_media_idle(&h.player);
        assert_eq!(h.output.activity(), Activity::Idle);
    }

    #[test]
    fn a_spoken_response_pauses_plain_media_and_it_resumes_after_the_settle() {
        let addr = serve_twice(live, spoken);
        let (h, tape) = taped(addr);
        h.player.play(&url(addr), Order::now()).unwrap();
        tape.wait_for_begins(1);
        let reply = ticket();
        h.player
            .speak(&[&url(addr)], Order::now(), reply.completion())
            .unwrap();
        assert!(played(&reply));
        let media = CUE_FORMAT;
        let speech = Format {
            rate: 8_000,
            channels: 2,
        };
        tape.wait_for_begins(3);
        assert_eq!(tape.begins(), [media, speech, media]);
        let ended = tape.last_before_begin(3);
        assert!(tape.at_begin(3).duration_since(ended) >= Duration::from_millis(40));
        assert_eq!(tape.count(&Mark::Discard), 0);
        h.player.stop();
        wait_media_idle(&h.player);
    }

    #[test]
    fn plain_media_asked_during_an_announcement_starts_after_it_and_the_settle() {
        let addr = serve_twice(announced, live);
        let (h, tape) = taped(addr);
        h.player.announce(&url(addr), Order::now()).unwrap();
        h.player.play(&url(addr), Order::now()).unwrap();
        let report = wait_report(&h.player);
        assert_eq!(report.outcome, Outcome::Finished);
        assert_eq!(report.frames, 4800);
        tape.wait_for_begins(3);
        assert_eq!(tape.begins(), [CUE_FORMAT; 3]);
        let ended = tape.last_before_begin(3);
        assert!(tape.at_begin(3).duration_since(ended) >= Duration::from_millis(40));
        let mut media = tape.written_since(2);
        let started = Instant::now();
        while media.is_empty() && started.elapsed() < Duration::from_secs(4) {
            thread::sleep(Duration::from_millis(2));
            media = tape.written_since(2);
        }
        assert!(!media.is_empty());
        assert!(media.iter().all(|(_, first)| *first != SPOKEN_LEVEL));
        h.player.stop();
        wait_media_idle(&h.player);
    }

    #[test]
    fn a_stop_while_media_waits_ends_it_for_good() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (h, tape) = taped(addr);
        h.listening.store(true, Ordering::SeqCst);
        h.player.play(&url(addr), Order::now()).unwrap();
        h.player.enqueue(&url(addr), Order::now()).unwrap();
        assert_eq!(h.output.activity(), Activity::Playing);
        h.player.stop();
        assert_eq!(h.output.activity(), Activity::Idle);
        h.listening.store(false, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(250));
        assert!(listener.accept().is_err());
        assert!(tape.marks().is_empty());
        assert_eq!(h.output.activity(), Activity::Idle);
        wait_media_idle(&h.player);
    }

    #[test]
    fn speech_plays_its_sources_in_order() {
        let (before, after) = (wav(pcm(960)), wav(pcm(4800)));
        let path = std::env::temp_dir().join(format!("opendot-order-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        let player = Player::new(
            vec![origin(before.addr), origin(after.addr)],
            quick(),
            Box::new(Capture::create(SoftwareSink::default(), &path).unwrap()),
            output,
            Box::new(|| false),
        );
        let ticket = ticket();
        let urls = [&*url(before.addr), &*url(after.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        assert!(played(&ticket));
        let captured = std::fs::read(&path).unwrap();
        assert_eq!(captured, [pcm(960), pcm(4800)].concat());
        std::fs::remove_file(&path).unwrap();
        let report = settle(&player);
        assert_eq!(report.frames, 480 + 2400);
    }

    #[derive(Default)]
    pub(crate) struct Log {
        events: Mutex<Vec<&'static str>>,
        changed: std::sync::Condvar,
    }

    impl Log {
        fn push(&self, event: &'static str) {
            self.events.lock().unwrap().push(event);
            self.changed.notify_all();
        }

        fn events(&self) -> Vec<&'static str> {
            let mut events = self.events.lock().unwrap().clone();
            events.dedup();
            events
        }

        pub(crate) fn count(&self, event: &str) -> usize {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| **e == event)
                .count()
        }

        pub(crate) fn wait_for(&self, event: &str, count: usize) {
            let (events, timeout) = self
                .changed
                .wait_timeout_while(
                    self.events.lock().unwrap(),
                    Duration::from_secs(3),
                    |events| events.iter().filter(|e| **e == event).count() < count,
                )
                .unwrap();
            assert!(
                !timeout.timed_out(),
                "{event} {count} not reached: {events:?}"
            );
        }
    }

    struct Logged {
        log: Arc<Log>,
        fail: usize,
        hang: usize,
        hold: usize,
        released: Arc<AtomicBool>,
    }

    impl Logged {
        fn new(log: &Arc<Log>, fail: usize, hang: usize) -> Box<Self> {
            Box::new(Self {
                log: Arc::clone(log),
                fail,
                hang,
                hold: 0,
                released: Arc::default(),
            })
        }

        fn held(log: &Arc<Log>, fail: usize, hold: usize) -> (Box<Self>, Arc<AtomicBool>) {
            let released = Arc::new(AtomicBool::new(false));
            let sink = Box::new(Self {
                log: Arc::clone(log),
                fail,
                hang: 0,
                hold,
                released: Arc::clone(&released),
            });
            (sink, released)
        }

        fn wait(&self, until: impl Fn() -> bool) {
            let started = Instant::now();
            while !until() && started.elapsed() < Duration::from_secs(3) {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    impl Sink for Logged {
        fn begin(&mut self, _: Format) {
            self.log.push("begin");
        }

        fn write(&mut self, _: &[u8], cancel: &AtomicBool) -> bool {
            self.log.push("write");
            !cancel.load(Ordering::SeqCst)
        }

        fn drain(&mut self, cancel: &AtomicBool) -> bool {
            self.log.push("drain");
            let number = self.log.count("drain");
            let ok = if number == self.hang {
                self.wait(|| cancel.load(Ordering::SeqCst));
                false
            } else {
                if number == self.hold {
                    self.wait(|| {
                        self.released.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst)
                    });
                }
                number != self.fail && !cancel.load(Ordering::SeqCst)
            };
            self.log.push("drained");
            ok
        }

        fn discard(&mut self) {
            self.log.push("discard");
        }
    }

    pub(crate) fn logged_player(origins: &[SocketAddr], sink: Device) -> Player {
        patient_player(origins, sink, quick())
    }

    pub(crate) fn patient_player(origins: &[SocketAddr], sink: Device, limits: Limits) -> Player {
        let output = Arc::new(Output::default());
        output.set_percent(100, "test");
        Player::new(
            origins.iter().map(|addr| origin(*addr)).collect(),
            limits,
            sink,
            output,
            Box::new(|| false),
        )
    }

    fn slow(release: mpsc::Receiver<()>, audio: Vec<u8>) -> crate::http_source::tests::Script {
        serve(move |mut s| {
            let _ = release.recv_timeout(Duration::from_secs(3));
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&audio);
        })
    }

    fn seen(
        log: &Arc<Log>,
        then: Vec<u8>,
    ) -> (
        crate::http_source::tests::Script,
        mpsc::Receiver<Vec<&'static str>>,
    ) {
        let (sender, receiver) = mpsc::channel();
        let log = Arc::clone(log);
        let script = serve(move |mut s| {
            let _ = sender.send(log.events());
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&then);
        });
        (script, receiver)
    }

    fn silent() -> (
        crate::http_source::tests::Script,
        mpsc::Receiver<()>,
        mpsc::Sender<()>,
    ) {
        let (accepted, asked) = mpsc::channel();
        let (finish, finished) = mpsc::channel::<()>();
        let script = serve(move |s| {
            let _ = accepted.send(());
            let _ = finished.recv_timeout(Duration::from_secs(10));
            drop(s);
        });
        (script, asked, finish)
    }

    fn refused() -> crate::http_source::tests::Script {
        serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        })
    }

    const FIRST: [&str; 4] = ["begin", "write", "drain", "drained"];
    const TWICE: [&str; 8] = [
        "begin", "write", "drain", "drained", "begin", "write", "drain", "drained",
    ];

    #[test]
    fn the_cue_is_drained_while_a_slow_source_is_still_opening() {
        let log = Arc::new(Log::default());
        let (release, held) = mpsc::channel();
        let script = slow(held, pcm(960));
        let player = logged_player(&[script.addr], Logged::new(&log, 0, 0));
        player.announce(&url(script.addr), Order::now()).unwrap();
        log.wait_for("drained", 1);
        assert_eq!(log.events(), FIRST);
        release.send(()).unwrap();
        assert_eq!(settle(&player).outcome, Outcome::Finished);
        assert_eq!(log.events(), TWICE);
        assert_eq!(log.count("drain"), 2);
    }

    #[test]
    fn the_next_target_is_opened_while_the_previous_one_drains() {
        let log = Arc::new(Log::default());
        let first = wav(pcm(960));
        let (second, opened) = seen(&log, pcm(960));
        let (sink, release) = Logged::held(&log, 0, 1);
        let player = logged_player(&[first.addr, second.addr], sink);
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        opened.recv_timeout(Duration::from_secs(3)).unwrap();
        log.wait_for("drain", 1);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(log.events(), ["begin", "write", "drain"]);
        release.store(true, Ordering::SeqCst);
        assert!(played(&ticket));
        assert_eq!(settle(&player).outcome, Outcome::Finished);
        assert_eq!(log.events(), TWICE);
        assert_eq!(log.count("drain"), 2);
        assert_eq!(log.count("discard"), 0);
    }

    #[test]
    fn the_next_target_waits_for_a_slow_open_after_its_predecessor_has_drained() {
        let log = Arc::new(Log::default());
        let first = wav(pcm(960));
        let (release, held) = mpsc::channel();
        let second = slow(held, pcm(960));
        let player = logged_player(&[first.addr, second.addr], Logged::new(&log, 0, 0));
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        log.wait_for("drained", 1);
        assert_eq!(log.events(), FIRST);
        release.send(()).unwrap();
        assert!(played(&ticket));
        assert_eq!(settle(&player).outcome, Outcome::Finished);
        assert_eq!(log.events(), TWICE);
        assert_eq!(log.count("drain"), 2);
    }

    #[test]
    fn at_most_one_target_is_opened_ahead_of_the_one_playing() {
        let log = Arc::new(Log::default());
        let first = wav(pcm(960));
        let second = wav(pcm(960));
        let (third, opened) = seen(&log, pcm(960));
        let player = logged_player(
            &[first.addr, second.addr, third.addr],
            Logged::new(&log, 0, 0),
        );
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr), &*url(third.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        assert!(played(&ticket));
        let at_open = opened.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            at_open[..6],
            ["begin", "write", "drain", "drained", "begin", "write"]
        );
        assert_eq!(settle(&player).outcome, Outcome::Finished);
        assert_eq!(log.events(), [TWICE.as_slice(), &FIRST].concat());
        assert_eq!(log.count("drain"), 3);
    }

    #[test]
    fn a_failed_cue_drain_plays_no_speech_and_is_not_drained_again() {
        let log = Arc::new(Log::default());
        let script = wav(pcm(960));
        let player = logged_player(&[script.addr], Logged::new(&log, 1, 0));
        player.announce(&url(script.addr), Order::now()).unwrap();
        let report = settle(&player);
        assert_eq!(report.outcome, Outcome::Failed(output_failed()));
        assert_eq!(report.frames, 0);
        assert_eq!(log.events(), FIRST);
        assert_eq!(log.count("drain"), 1);
    }

    #[test]
    fn a_failed_drain_between_targets_begins_nothing_further_and_is_not_repeated() {
        let log = Arc::new(Log::default());
        let first = wav(pcm(960));
        let second = wav(pcm(960));
        let player = logged_player(&[first.addr, second.addr], Logged::new(&log, 1, 0));
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        assert!(!played(&ticket));
        let report = settle(&player);
        assert_eq!(report.outcome, Outcome::Failed(output_failed()));
        assert_eq!(report.frames, 480);
        assert_eq!(log.events(), FIRST);
        assert_eq!(log.count("drain"), 1);
        assert_eq!(log.count("discard"), 0);
    }

    #[test]
    fn a_failed_drain_is_kept_when_the_next_open_finishes_later() {
        let log = Arc::new(Log::default());
        let first = wav(pcm(960));
        let (release, held) = mpsc::channel();
        let second = slow(held, pcm(960));
        let player = logged_player(&[first.addr, second.addr], Logged::new(&log, 1, 0));
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        log.wait_for("drained", 1);
        release.send(()).unwrap();
        assert_eq!(settle(&player).outcome, Outcome::Failed(output_failed()));
        assert!(!played(&ticket));
        assert_eq!(log.events(), FIRST);
        assert_eq!(log.count("drain"), 1);
    }

    #[test]
    fn a_failed_open_is_kept_when_the_drain_finishes_later_and_is_not_repeated() {
        let log = Arc::new(Log::default());
        let first = wav(pcm(960));
        let second = refused();
        let (sink, release) = Logged::held(&log, 0, 1);
        let player = logged_player(&[first.addr, second.addr], sink);
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        log.wait_for("drain", 1);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(log.events(), ["begin", "write", "drain"]);
        release.store(true, Ordering::SeqCst);
        let report = settle(&player);
        assert!(matches!(&report.outcome, Outcome::Failed(r) if *r != output_failed()));
        assert!(!played(&ticket));
        assert_eq!(log.events(), FIRST);
        assert_eq!(log.count("drain"), 1);
        assert_eq!(log.count("discard"), 0);
    }

    #[test]
    fn a_message_plays_without_the_sound_before_it_when_that_sound_fails() {
        let broken: [(&str, &[&[u8]]); 5] = [
            ("an error", &[b"HTTP/1.1 404 Not Found\r\n\r\n"]),
            ("closed without an answer", &[]),
            ("an empty body", &[b"HTTP/1.1 200 OK\r\n\r\n"]),
            (
                "no sound",
                &[b"HTTP/1.1 200 OK\r\n\r\n", b"these are words"],
            ),
            (
                "a header alone",
                &[b"HTTP/1.1 200 OK\r\n\r\n", &header(48_000, 1, None)],
            ),
        ];
        for (name, answer) in broken {
            let answer = answer.concat();
            let first = serve(move |mut s| drop(s.write_all(&answer)));
            let second = wav(pcm(960));
            let log = Arc::new(Log::default());
            let player = logged_player(&[first.addr, second.addr], Logged::new(&log, 0, 0));
            let ticket = ticket();
            let urls = [&*url(first.addr), &*url(second.addr)];
            player
                .speak(&urls, Order::now(), ticket.completion())
                .unwrap();
            assert!(played(&ticket), "{name}");
            let report = settle(&player);
            assert_eq!(report.outcome, Outcome::Finished, "{name}");
            assert_eq!(report.frames, 480, "{name}");
            assert_eq!(log.events(), FIRST, "{name}");
            assert!(player.healthy(), "{name}");
        }
    }

    #[test]
    fn a_message_plays_after_a_sound_that_broke_off() {
        let first = serve(|mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 90000\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, Some(80_000)));
            let _ = s.write_all(&pcm(BLOCK_BYTES));
        });
        let second = wav(pcm(960));
        let log = Arc::new(Log::default());
        let player = logged_player(&[first.addr, second.addr], Logged::new(&log, 0, 0));
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        assert!(played(&ticket));
        let report = settle(&player);
        assert_eq!(report.outcome, Outcome::Finished);
        assert_eq!(report.frames, (BLOCK_BYTES / 2 + 480) as u64);
        assert_eq!(log.events(), TWICE);
    }

    #[test]
    fn a_message_waits_only_shortly_for_a_silent_sound_before_it() {
        let (first, asked, finish) = silent();
        let second = serve_within(Duration::from_secs(10), |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = s.write_all(&header(48_000, 1, None));
            let _ = s.write_all(&pcm(960));
        });
        let log = Arc::new(Log::default());
        let sink = Logged::new(&log, 0, 0);
        let player = patient_player(&[first.addr, second.addr], sink, patient());
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        let started = Instant::now();
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        asked.recv_timeout(Duration::from_secs(3)).unwrap();
        thread::sleep(LEAD_IN.saturating_sub(started.elapsed()));
        assert!(played(&ticket));
        assert!(started.elapsed() < LEAD_IN + Duration::from_secs(2));
        assert_eq!(settle(&player).outcome, Outcome::Finished);
        assert_eq!(log.events(), FIRST);
        drop(finish);
    }

    #[test]
    fn a_stop_during_a_silent_sound_plays_no_message() {
        let (first, asked, finish) = silent();
        let (idle, second) = idle_origin();
        let log = Arc::new(Log::default());
        let sink = Logged::new(&log, 0, 0);
        let player = patient_player(&[first.addr, second], sink, patient());
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second)];
        let id = player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        asked.recv_timeout(Duration::from_secs(3)).unwrap();
        player.hush(id);
        assert!(!played(&ticket));
        assert_eq!(settle(&player).outcome, Outcome::Stopped);
        assert!(unvisited(&idle));
        assert_eq!(log.count("begin"), 0);
        drop(finish);
    }

    #[test]
    fn an_output_that_fails_in_the_sound_plays_no_message() {
        let first = wav(pcm(960));
        let (idle, second) = idle_origin();
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        gate.release();
        let sink = Brittle::new(&log, Fault::Write, &gate);
        let player = logged_player(&[first.addr, second], sink);
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        assert!(!played(&ticket));
        assert_eq!(settle(&player).outcome, Outcome::Failed(output_failed()));
        assert!(unvisited(&idle));
        assert!(!player.healthy());
    }

    #[test]
    fn a_cancel_during_the_cue_drain_discards_once_and_plays_nothing_more() {
        let log = Arc::new(Log::default());
        let (release, held) = mpsc::channel();
        let script = slow(held, pcm(960));
        let player = logged_player(&[script.addr], Logged::new(&log, 0, 1));
        player.announce(&url(script.addr), Order::now()).unwrap();
        log.wait_for("drain", 1);
        player.interrupt();
        let report = settle(&player);
        assert_eq!(report.outcome, Outcome::Interrupted);
        assert_eq!(report.frames, 0);
        assert_eq!(log.events(), [FIRST.as_slice(), &["discard"]].concat());
        assert_eq!(log.count("drain"), 1);
        drop(release);
    }

    #[test]
    fn a_cancel_during_the_drain_between_targets_discards_once_and_begins_nothing_further() {
        let log = Arc::new(Log::default());
        let first = wav(pcm(960));
        let (second, opened) = seen(&log, pcm(960));
        let player = logged_player(&[first.addr, second.addr], Logged::new(&log, 0, 1));
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        let id = player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        opened.recv_timeout(Duration::from_secs(3)).unwrap();
        log.wait_for("drain", 1);
        assert_eq!(log.events(), ["begin", "write", "drain"]);
        player.hush(id);
        assert_eq!(settle(&player).outcome, Outcome::Stopped);
        assert!(!played(&ticket));
        assert_eq!(log.events(), [FIRST.as_slice(), &["discard"]].concat());
        assert_eq!(log.count("drain"), 1);
    }

    fn patient() -> Limits {
        Limits {
            response: Duration::from_secs(10),
            stall: Duration::from_secs(10),
            ..quick()
        }
    }

    #[test]
    fn a_failed_cue_drain_does_not_wait_for_a_silent_source() {
        let log = Arc::new(Log::default());
        let (script, asked, finish) = silent();
        let (sink, release) = Logged::held(&log, 1, 1);
        let player = patient_player(&[script.addr], sink, patient());
        player.announce(&url(script.addr), Order::now()).unwrap();
        asked.recv_timeout(Duration::from_secs(3)).unwrap();
        log.wait_for("drain", 1);
        assert_eq!(log.events(), ["begin", "write", "drain"]);
        let released = Instant::now();
        release.store(true, Ordering::SeqCst);
        let report = settle(&player);
        assert!(released.elapsed() < Duration::from_secs(2));
        assert_eq!(report.outcome, Outcome::Failed(output_failed()));
        assert_eq!(report.frames, 0);
        assert_eq!(log.events(), FIRST);
        assert_eq!(log.count("drain"), 1);
        assert_eq!(log.count("discard"), 0);
        drop(finish);
    }

    #[test]
    fn a_failed_drain_between_targets_does_not_wait_for_a_silent_source() {
        let log = Arc::new(Log::default());
        let first = wav(pcm(960));
        let (second, asked, finish) = silent();
        let (sink, release) = Logged::held(&log, 1, 1);
        let player = patient_player(&[first.addr, second.addr], sink, patient());
        let ticket = ticket();
        let urls = [&*url(first.addr), &*url(second.addr)];
        player
            .speak(&urls, Order::now(), ticket.completion())
            .unwrap();
        asked.recv_timeout(Duration::from_secs(3)).unwrap();
        log.wait_for("drain", 1);
        assert_eq!(log.events(), ["begin", "write", "drain"]);
        let released = Instant::now();
        release.store(true, Ordering::SeqCst);
        let report = settle(&player);
        assert!(released.elapsed() < Duration::from_secs(2));
        assert_eq!(report.outcome, Outcome::Failed(output_failed()));
        assert_eq!(report.frames, 480);
        assert!(!played(&ticket));
        assert_eq!(log.events(), FIRST);
        assert_eq!(log.count("drain"), 1);
        assert_eq!(log.count("discard"), 0);
        drop(finish);
    }

    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Fault {
        Never,
        Write,
        Discard,
    }

    pub(crate) struct Brittle {
        log: Arc<Log>,
        fault: Fault,
        broken: bool,
        gate: Arc<Gate>,
    }

    impl Brittle {
        pub(crate) fn new(log: &Arc<Log>, fault: Fault, gate: &Arc<Gate>) -> Box<Self> {
            Box::new(Self {
                log: Arc::clone(log),
                fault,
                broken: false,
                gate: Arc::clone(gate),
            })
        }
    }

    impl Sink for Brittle {
        fn begin(&mut self, _: Format) {
            self.log.push("begin");
        }

        fn write(&mut self, _: &[u8], cancel: &AtomicBool) -> bool {
            self.log.push("write");
            if self.fault == Fault::Write {
                self.broken = true;
                return false;
            }
            !cancel.load(Ordering::SeqCst)
        }

        fn drain(&mut self, cancel: &AtomicBool) -> bool {
            self.log.push("drain");
            !cancel.load(Ordering::SeqCst)
        }

        fn discard(&mut self) {
            self.log.push("discard");
            if self.fault == Fault::Discard {
                self.broken = true;
            }
            self.gate.enter();
        }

        fn healthy(&self) -> bool {
            !self.broken
        }
    }

    fn idle_origin() -> (TcpListener, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        (listener, addr)
    }

    fn unvisited(listener: &TcpListener) -> bool {
        listener.set_nonblocking(true).unwrap();
        matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
    }

    fn refuses_everything(player: &Player, addr: SocketAddr) {
        let before = player.generation();
        let source = url(addr);
        for _ in 0..2 {
            assert_eq!(player.play(&source, Order::now()), Err(output_failed()));
            assert_eq!(player.enqueue(&source, Order::now()), Err(output_failed()));
            assert_eq!(player.announce(&source, Order::now()), Err(output_failed()));
            let refused = ticket();
            assert_eq!(
                player.speak(&[&source], Order::now(), refused.completion()),
                Err(output_failed())
            );
            assert!(!played(&refused));
        }
        assert_eq!(player.generation(), before);
        assert!(player.quiet() && !player.playing());
        assert!(!player.healthy());
    }

    #[test]
    fn a_queued_replacement_fetches_nothing_when_the_output_fails_under_the_worker_it_replaced() {
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        let (first, hold) = held(constant(10_000, 48_000));
        let (idle, away) = idle_origin();
        let player = logged_player(
            &[first.addr, away],
            Brittle::new(&log, Fault::Discard, &gate),
        );
        assert!(player.healthy());
        let running = ticket();
        player
            .speak(&[&url(first.addr)], Order::now(), running.completion())
            .unwrap();
        log.wait_for("write", 1);
        let queued = ticket();
        player
            .speak(&[&url(away)], Order::now(), queued.completion())
            .unwrap();
        gate.wait_entered(1);
        assert_eq!(player.shared.workers.load(Ordering::SeqCst), 2);
        assert!(!player.quiet());
        gate.release();
        wait_quiet(&player);
        assert!(!player.healthy());
        assert!(!played(&queued));
        let report = settle(&player);
        assert_eq!(report.outcome, Outcome::Failed(output_failed()));
        assert_eq!(report.frames, 0);
        assert_eq!(log.count("begin"), 1);
        assert_eq!(log.count("discard"), 1);
        assert!(unvisited(&idle));
        refuses_everything(&player, first.addr);
        assert!(unvisited(&idle));
        drop(hold);
    }

    #[test]
    fn a_queued_replacement_runs_when_the_output_stays_healthy() {
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        let (first, hold) = held(constant(10_000, 48_000));
        let second = wav(pcm(960));
        let player = logged_player(
            &[first.addr, second.addr],
            Brittle::new(&log, Fault::Never, &gate),
        );
        let running = ticket();
        player
            .speak(&[&url(first.addr)], Order::now(), running.completion())
            .unwrap();
        log.wait_for("write", 1);
        let queued = ticket();
        player
            .speak(&[&url(second.addr)], Order::now(), queued.completion())
            .unwrap();
        gate.wait_entered(1);
        assert!(player.healthy());
        gate.release();
        assert!(played(&queued));
        let report = settle(&player);
        assert_eq!(report.outcome, Outcome::Finished);
        assert_eq!(report.frames, 480);
        assert_eq!(log.count("begin"), 2);
        assert!(player.healthy());
        assert!(second.handle.join().unwrap().is_some());
        drop(hold);
    }

    #[test]
    fn a_stop_or_an_interrupt_with_a_working_halt_leaves_the_player_healthy() {
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        gate.release();
        let (stopped, hold_stopped) = held(constant(10_000, 48_000));
        let (interrupted, hold_interrupted) = held(constant(10_000, 48_000));
        let next = wav(pcm(960));
        let player = logged_player(
            &[stopped.addr, interrupted.addr, next.addr],
            Brittle::new(&log, Fault::Never, &gate),
        );
        let first = ticket();
        player
            .speak(&[&url(stopped.addr)], Order::now(), first.completion())
            .unwrap();
        log.wait_for("write", 1);
        player.stop();
        wait_quiet(&player);
        assert!(player.healthy());
        assert_eq!(settle(&player).outcome, Outcome::Stopped);
        let writes = log.count("write");
        let second = ticket();
        player
            .speak(&[&url(interrupted.addr)], Order::now(), second.completion())
            .unwrap();
        log.wait_for("write", writes + 1);
        player.interrupt();
        wait_quiet(&player);
        assert!(player.healthy());
        assert_eq!(settle(&player).outcome, Outcome::Interrupted);
        let ticket = ticket();
        player
            .speak(&[&url(next.addr)], Order::now(), ticket.completion())
            .unwrap();
        assert!(played(&ticket));
        assert_eq!(settle(&player).outcome, Outcome::Finished);
        assert!(player.healthy());
        assert_eq!(log.count("discard"), 2);
        drop((hold_stopped, hold_interrupted));
    }

    #[test]
    fn a_failed_halt_after_a_stop_makes_the_player_refuse_everything() {
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        let (first, hold) = held(constant(10_000, 48_000));
        let player = logged_player(&[first.addr], Brittle::new(&log, Fault::Discard, &gate));
        let running = ticket();
        player
            .speak(&[&url(first.addr)], Order::now(), running.completion())
            .unwrap();
        log.wait_for("write", 1);
        player.stop();
        gate.wait_entered(1);
        assert!(!player.quiet());
        gate.release();
        wait_quiet(&player);
        assert!(!player.healthy());
        assert_eq!(settle(&player).outcome, Outcome::Stopped);
        refuses_everything(&player, first.addr);
        player.close();
        assert!(!player.wait_closed(Instant::now() + Duration::from_secs(2)));
        assert!(player.shared.handles().is_empty());
        drop(hold);
    }

    #[test]
    fn a_failed_write_makes_the_player_unhealthy_before_it_goes_quiet() {
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        gate.release();
        let source = wav(pcm(4800));
        let player = logged_player(&[source.addr], Brittle::new(&log, Fault::Write, &gate));
        let ticket = ticket();
        player
            .speak(&[&url(source.addr)], Order::now(), ticket.completion())
            .unwrap();
        wait_quiet(&player);
        assert!(!player.healthy());
        assert!(!played(&ticket));
        assert_eq!(settle(&player).outcome, Outcome::Failed(output_failed()));
        refuses_everything(&player, source.addr);
    }

    fn serve_api(player: Player) -> (Arc<Player>, SocketAddr) {
        let player = Arc::new(player);
        let mut config = noise_config();
        config.output = Some(Arc::clone(&player.shared.output));
        config.player = Some(Arc::clone(&player) as Arc<dyn Playback>);
        (player, start(config))
    }

    fn subscribe_to_problem(addr: SocketAddr, failed: bool) -> NoiseClient {
        let mut client = NoiseClient::connect(addr);
        client.handshake(KEY).unwrap();
        client.send(1, &[]);
        client.expect(2);
        client.send(20, &[]);
        client.expect(25);
        assert_eq!(
            client.expect(output::PROBLEM_STATE_RESPONSE),
            problem(failed)
        );
        client.expect(output::STATE_RESPONSE);
        client
    }

    fn problem(failed: bool) -> Vec<u8> {
        output::problem_state(fnv1_hash(output::PROBLEM_OBJECT_ID), failed)
    }

    fn next_problem(client: &mut NoiseClient) -> Vec<u8> {
        loop {
            match client.receive().expect("connection closed") {
                (output::PROBLEM_STATE_RESPONSE, payload) => return payload,
                (kind, _) => assert_eq!(kind, output::STATE_RESPONSE),
            }
        }
    }

    fn no_problem_before_the_pong(client: &mut NoiseClient) {
        client.send(7, &[]);
        loop {
            match client.receive().expect("connection closed").0 {
                8 => return,
                kind => assert_eq!(kind, output::STATE_RESPONSE),
            }
        }
    }

    #[test]
    fn a_failed_halt_turns_the_output_problem_on_for_good_while_the_player_is_idle() {
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        let (first, hold) = held(constant(10_000, 48_000));
        let (player, addr) = serve_api(logged_player(
            &[first.addr],
            Brittle::new(&log, Fault::Discard, &gate),
        ));
        let mut clients = [(); 2].map(|()| subscribe_to_problem(addr, false));
        player.play(&url(first.addr), Order::now()).unwrap();
        log.wait_for("write", 1);
        player.stop();
        gate.wait_entered(1);
        for client in &mut clients {
            no_problem_before_the_pong(client);
        }
        gate.release();
        for client in &mut clients {
            assert_eq!(next_problem(client), problem(true));
        }
        wait_quiet(&player);
        assert!(!player.healthy() && !player.playing());
        refuses_everything(&player, first.addr);
        player.stop();
        for client in &mut clients {
            no_problem_before_the_pong(client);
        }
        drop(clients);
        no_problem_before_the_pong(&mut subscribe_to_problem(addr, true));
        drop(hold);
    }

    #[test]
    fn a_failed_write_turns_the_output_problem_on() {
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        gate.release();
        let source = wav(pcm(4800));
        let (player, addr) = serve_api(logged_player(
            &[source.addr],
            Brittle::new(&log, Fault::Write, &gate),
        ));
        let mut client = subscribe_to_problem(addr, false);
        player.play(&url(source.addr), Order::now()).unwrap();
        assert_eq!(next_problem(&mut client), problem(true));
        assert!(!player.healthy());
    }

    #[test]
    fn a_stop_a_finish_and_a_missing_source_leave_the_output_problem_off() {
        let log = Arc::new(Log::default());
        let gate = Arc::new(Gate::default());
        gate.release();
        let (stopped, hold) = held(constant(10_000, 48_000));
        let finished = wav(pcm(960));
        let missing = dead_origin();
        let (player, addr) = serve_api(logged_player(
            &[stopped.addr, finished.addr, missing],
            Brittle::new(&log, Fault::Never, &gate),
        ));
        let mut client = subscribe_to_problem(addr, false);
        player.play(&url(stopped.addr), Order::now()).unwrap();
        log.wait_for("write", 1);
        player.stop();
        wait_quiet(&player);
        for source in [finished.addr, missing] {
            player.play(&url(source), Order::now()).unwrap();
            wait_quiet(&player);
        }
        assert!(player.healthy());
        no_problem_before_the_pong(&mut client);
        subscribe_to_problem(addr, false);
        drop(hold);
    }
}
