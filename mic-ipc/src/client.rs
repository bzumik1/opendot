use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::mem;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use crate::helper::{Cause, Fault, Helper, Identity, Retired};
use crate::{CLEAN_SAMPLES, MICS_SAMPLES, REFERENCE_SAMPLES};

#[derive(Clone, Debug)]
pub struct Config {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub identity: Option<Identity>,
    pub block_deadline: Duration,
    pub reset_deadline: Duration,
    pub start_deadline: Duration,
    pub retry_min: Duration,
    pub retry_max: Duration,
}

impl Config {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            identity: None,
            block_deadline: Duration::from_millis(15),
            reset_deadline: Duration::from_millis(500),
            start_deadline: Duration::from_secs(2),
            retry_min: Duration::from_millis(250),
            retry_max: Duration::from_secs(30),
        }
    }

    fn valid(&self) -> bool {
        self.program.is_absolute()
            && self.retry_min <= self.retry_max
            && [
                self.block_deadline,
                self.reset_deadline,
                self.start_deadline,
                self.retry_min,
            ]
            .iter()
            .all(|limit| !limit.is_zero())
            && [
                self.block_deadline,
                self.reset_deadline,
                self.start_deadline,
                self.retry_max,
            ]
            .iter()
            .all(|limit| *limit <= Duration::from_secs(3600))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Clean,
    Silence,
    Bypass,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub ready: bool,
    pub pid: Option<u32>,
    pub starts: u64,
    pub resets: u64,
    pub faults: u64,
    pub last_fault: Option<Fault>,
    pub last_exit: Option<ExitStatus>,
}

#[derive(Default)]
enum Slot {
    #[default]
    Empty,
    Ready(Helper),
    ResetSent(Helper, Instant),
    AwaitingReset,
    Retired(Retired),
}

#[derive(Default)]
struct State {
    slot: Slot,
    closed: bool,
    status: Status,
}

impl State {
    fn fail(&mut self, fault: Fault) {
        self.status.faults = self.status.faults.saturating_add(1);
        self.status.last_fault = Some(fault);
    }

    fn publish(&mut self, helper: Helper) {
        self.status.pid = Some(helper.pid());
        self.slot = Slot::Ready(helper);
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Client {
    shared: Arc<Shared>,
    open: bool,
    block_deadline: Duration,
    reset_deadline: Duration,
}

impl Client {
    pub fn start(config: Config) -> io::Result<Self> {
        if !config.valid() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "the program must be an absolute path and every limit between zero and an hour",
            ));
        }
        let shared = Arc::new(Shared::default());
        let client = Self {
            shared: Arc::clone(&shared),
            open: false,
            block_deadline: config.block_deadline,
            reset_deadline: config.reset_deadline,
        };
        thread::Builder::new()
            .name("mic-ipc".into())
            .spawn(move || Worker::new(config).run(&shared))?;
        Ok(client)
    }

    pub fn gate_opened(&mut self) {
        self.open = true;
    }

    pub fn gate_closed(&mut self) {
        if !mem::replace(&mut self.open, false) {
            return;
        }
        let mut state = self.shared.lock();
        let mut helper = match mem::take(&mut state.slot) {
            Slot::Ready(helper) => helper,
            other => {
                state.slot = other;
                return;
            }
        };
        let deadline = Instant::now() + self.reset_deadline;
        state.slot = match helper.request_reset(Instant::now() + self.block_deadline) {
            Ok(()) => Slot::ResetSent(helper, deadline),
            Err(cause) => {
                state.fail(Fault::Reset(cause));
                Slot::Retired(helper.retire())
            }
        };
        drop(state);
        self.shared.changed.notify_one();
    }

    pub fn process(
        &mut self,
        mics: &[i32; MICS_SAMPLES],
        reference: Option<&[i32; REFERENCE_SAMPLES]>,
        out: &mut [i16; CLEAN_SAMPLES],
    ) -> Output {
        out.fill(0);
        if !self.open {
            return Output::Silence;
        }
        let deadline = Instant::now() + self.block_deadline;
        let mut state = match self.shared.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return Output::Silence,
        };
        let fault = match &mut state.slot {
            Slot::Ready(helper) => match helper.process(mics, reference, out, deadline) {
                Ok(()) => return Output::Clean,
                Err(cause) => Fault::Process(cause),
            },
            Slot::ResetSent(..) | Slot::AwaitingReset => return Output::Silence,
            Slot::Empty | Slot::Retired(_) => return Output::Bypass,
        };
        out.fill(0);
        state.fail(fault);
        if let Slot::Ready(helper) = mem::take(&mut state.slot) {
            state.slot = Slot::Retired(helper.retire());
        }
        drop(state);
        self.shared.changed.notify_one();
        Output::Bypass
    }

    pub fn status(&self) -> Status {
        let state = self.shared.lock();
        Status {
            ready: matches!(state.slot, Slot::Ready(_)),
            ..state.status
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.closed = true;
        state.slot = match mem::take(&mut state.slot) {
            Slot::Ready(helper) | Slot::ResetSent(helper, _) => Slot::Retired(helper.retire()),
            other => other,
        };
        drop(state);
        self.shared.changed.notify_one();
    }
}

enum Job {
    Start,
    Await(Helper, Instant),
    Reap(Retired),
    Stop,
}

struct Worker {
    config: Config,
    retry: Duration,
    retry_at: Option<Instant>,
}

impl Worker {
    fn new(config: Config) -> Self {
        Self {
            retry: config.retry_min,
            retry_at: None,
            config,
        }
    }

    fn run(mut self, shared: &Shared) {
        loop {
            match self.next(shared) {
                Job::Start => self.start(shared),
                Job::Await(helper, deadline) => Self::finish_reset(shared, helper, deadline),
                Job::Reap(retired) => self.reap(shared, retired),
                Job::Stop => return,
            }
        }
    }

    fn next(&self, shared: &Shared) -> Job {
        let mut state = shared.lock();
        loop {
            state = match mem::take(&mut state.slot) {
                Slot::Retired(retired) => return Job::Reap(retired),
                Slot::ResetSent(helper, deadline) => {
                    state.slot = Slot::AwaitingReset;
                    return Job::Await(helper, deadline);
                }
                Slot::Ready(helper) if state.closed => return Job::Reap(helper.retire()),
                Slot::Empty | Slot::AwaitingReset => {
                    if state.closed {
                        return Job::Stop;
                    }
                    let wait = self
                        .retry_at
                        .map(|at| at.saturating_duration_since(Instant::now()))
                        .filter(|wait| !wait.is_zero());
                    match wait {
                        None => return Job::Start,
                        Some(wait) => {
                            shared
                                .changed
                                .wait_timeout(state, wait)
                                .unwrap_or_else(PoisonError::into_inner)
                                .0
                        }
                    }
                }
                Slot::Ready(helper) => {
                    state.slot = Slot::Ready(helper);
                    shared
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner)
                }
            };
        }
    }

    fn back_off(&mut self, lived: Duration) {
        if lived >= self.config.retry_max {
            self.retry = self.config.retry_min;
        }
        self.retry_at = Some(Instant::now() + self.retry);
        self.retry = self.retry.saturating_mul(2).min(self.config.retry_max);
    }

    fn start(&mut self, shared: &Shared) {
        let deadline = Instant::now() + self.config.start_deadline;
        let mut helper = match Helper::spawn(&self.config) {
            Ok(helper) => helper,
            Err(cause) => {
                shared.lock().fail(Fault::Start(cause));
                self.back_off(Duration::ZERO);
                return;
            }
        };
        {
            let mut state = shared.lock();
            state.status.starts = state.status.starts.saturating_add(1);
        }
        match helper.handshake(deadline) {
            Ok(()) => shared.lock().publish(helper),
            Err(cause) => {
                let retired = helper.retire();
                shared.lock().fail(Fault::Start(cause));
                self.reap(shared, retired);
            }
        }
    }

    fn finish_reset(shared: &Shared, mut helper: Helper, deadline: Instant) {
        let result: Result<(), Cause> = helper.finish_reset(deadline);
        let mut state = shared.lock();
        match result {
            Ok(()) => {
                state.status.resets = state.status.resets.saturating_add(1);
                state.publish(helper);
            }
            Err(cause) => {
                state.fail(Fault::Reset(cause));
                state.slot = Slot::Retired(helper.retire());
            }
        }
    }

    fn reap(&mut self, shared: &Shared, retired: Retired) {
        let (exit, lived) = retired.reap();
        let mut state = shared.lock();
        state.status.pid = None;
        state.status.last_exit = exit;
        drop(state);
        self.back_off(lived);
    }
}
