use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bootctl::chosen::BootReason;
use bootctl::confirm::{SIGNED_STATEMENT_BYTES, SigningKey};
use bootctl::control::{Attempt, ControlError, Controller, Ledger, Order, Outcome, Reply, Seen};
use bootctl::identity::{BootId, BuildIdentity};

use crate::approved::{Approved, carried};
use crate::boot_ssh::Endpoint;
use crate::derived::{Trials, rollback_target};
use crate::files::{is_name, is_request};
use crate::install_stream::Prepared;
use crate::journal::{Done, Entries, Job, Journal, Op};
use crate::link::{InstallError, Link, LinkError};
use crate::measure::Sources;
use crate::registry::{Device, Registry};

const DISPATCH_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub idle: Duration,
    pub step: Duration,
    pub link_timeout: Duration,
    pub prepare_limit: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            idle: Duration::from_secs(30),
            step: Duration::from_secs(1),
            link_timeout: Duration::from_secs(30),
            prepare_limit: Duration::from_secs(300),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    Malformed,
    UnknownDevice,
    UnknownBuild,
    RequestReused,
    Busy,
    AttemptOpen,
    BuildFailed,
    AlreadyRunning,
    NothingToRollBackTo,
    RollbackTargetChanged,
    NotInTrial,
    NotFailed,
    Stopped,
}

impl Denied {
    pub fn code(self) -> &'static str {
        match self {
            Denied::Malformed => "malformed",
            Denied::UnknownDevice => "unknown_device",
            Denied::UnknownBuild => "unknown_build",
            Denied::RequestReused => "request_reused",
            Denied::Busy => "busy",
            Denied::AttemptOpen => "attempt_open",
            Denied::BuildFailed => "build_failed",
            Denied::AlreadyRunning => "already_running",
            Denied::NothingToRollBackTo => "nothing_to_roll_back_to",
            Denied::RollbackTargetChanged => "rollback_target_changed",
            Denied::NotInTrial => "not_in_trial",
            Denied::NotFailed => "not_failed",
            Denied::Stopped => "stopped",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Open,
    Finished(Option<String>),
}

#[derive(Clone, Debug)]
pub struct DeviceStatus {
    pub id: String,
    pub reachable: bool,
    pub seen: Option<Seen>,
    pub running: Option<String>,
    pub offer: String,
    pub versions: Vec<String>,
    pub blocked: Vec<String>,
    pub previous: Option<String>,
    pub job: Option<Job>,
    pub trial_open: bool,
    pub last_trial_refusal: Option<&'static str>,
    pub note: Option<String>,
    pub last: Option<Done>,
    pub reverted: bool,
}

#[derive(Debug)]
pub struct StartError(pub String);

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StartError {}

#[derive(Debug, Default)]
struct Live {
    reachable: bool,
    seen: Option<Seen>,
    note: Option<String>,
}

#[derive(Debug)]
struct Inner {
    control: Controller,
    journal: Journal,
    live: BTreeMap<String, Live>,
    fatal: Option<String>,
    started: bool,
    stop: bool,
    flights: BTreeSet<String>,
}

#[derive(Debug)]
struct SshInstall {
    control: Option<Arc<Endpoint>>,
    endpoint: Endpoint,
    approved: Approved,
    list: Vec<u8>,
}

#[derive(Debug)]
pub struct Service {
    ssh: Option<SshInstall>,
    registry: Registry,
    builds: PathBuf,
    approved: PathBuf,
    settings: Settings,
    inner: Mutex<Inner>,
    wake: Condvar,
}

enum Departure {
    Blocked,
    Ready(Option<String>),
}

enum Step {
    Again,
    Finish(Option<String>),
}

struct Fatal(String);

impl<E: fmt::Display> From<E> for Fatal {
    fn from(e: E) -> Self {
        Fatal(e.to_string())
    }
}

struct Flight<'a> {
    service: &'a Service,
    device: &'a str,
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.service
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .flights
            .remove(self.device);
        self.service.wake.notify_all();
    }
}

fn attempts<'a>(control: &'a Controller, device: &Device) -> impl Iterator<Item = &'a Attempt> {
    let key = device.key;
    control
        .ledger()
        .attempts()
        .iter()
        .filter(move |a| a.order.device == key)
}

fn refusal(e: &ControlError) -> Option<Denied> {
    match e {
        ControlError::AttemptOpen => Some(Denied::AttemptOpen),
        ControlError::BuildFailed => Some(Denied::BuildFailed),
        _ => None,
    }
}

fn storage(e: &ControlError) -> bool {
    matches!(
        e,
        ControlError::Io(_)
            | ControlError::Unusable
            | ControlError::Corrupt
            | ControlError::NoRandomness
    )
}

fn bound(registry: &Registry, jobs: &[Job]) -> Result<(), StartError> {
    for job in jobs {
        let listed = registry
            .device(&job.device)
            .and_then(|d| registry.build(d, &job.version).map(|b| (d, b)));
        let Some((device, build)) = listed else {
            return Err(StartError(format!(
                "the registry lacks {} or its version {}, which an open job needs",
                job.device, job.version
            )));
        };
        if device.key != job.key {
            return Err(StartError(format!(
                "the registry lists another public key for {} than the one its open job was accepted for, restore that registry entry or finish the job under the original registry",
                job.device
            )));
        }
        if build.package.identity != job.build {
            return Err(StartError(format!(
                "the registry names another build for version {} of {} than the one its open job was accepted for, restore that build line or finish the job under the original registry",
                job.version, job.device
            )));
        }
        if let Some((version, identity)) = &job.from {
            let Some(source) = registry.build(device, version) else {
                return Err(StartError(format!(
                    "the registry lacks version {version} of {}, the build that its open job departed from",
                    job.device
                )));
            };
            if source.package.identity != *identity {
                return Err(StartError(format!(
                    "the registry names another build for version {version} of {} than the one its open job departed from, restore that build line or finish the job under the original registry",
                    job.device
                )));
            }
        }
    }
    Ok(())
}

fn mismatch(job: &Job, why: String) -> StartError {
    StartError(format!(
        "the trial ledger does not match the open job of {}: {why}. Check the original journal and ledger before restarting",
        job.device
    ))
}

fn recorded(ledger: &Ledger, jobs: &[Job]) -> Result<(), StartError> {
    for job in jobs {
        let own: Vec<&Attempt> = ledger
            .attempts()
            .iter()
            .filter(|a| a.order.device == job.key)
            .collect();
        let before = job.attempts_before;
        if own.len() < before {
            return Err(mismatch(
                job,
                format!(
                    "the job was accepted after {before} attempts of the device and the ledger holds only {}",
                    own.len()
                ),
            ));
        }
        if before > 0 && own[before - 1].outcome == Outcome::Started {
            return Err(mismatch(
                job,
                "the attempt before the job is still open".to_owned(),
            ));
        }
        if job.op == Op::Rollback && job.sent {
            return Err(mismatch(job, "a rollback never sends a build".to_owned()));
        }
        match &own[before..] {
            [] => {}
            [attempt] => {
                if attempt.order.build != job.build {
                    return Err(mismatch(
                        job,
                        "its trial is recorded for another build".to_owned(),
                    ));
                }
                if job.op == Op::Install && !job.sent {
                    return Err(mismatch(
                        job,
                        "its trial is recorded although the job never sent a build".to_owned(),
                    ));
                }
            }
            later => {
                return Err(mismatch(
                    job,
                    format!(
                        "the ledger holds {} attempts of the device after the job was accepted",
                        later.len()
                    ),
                ));
            }
        }
    }
    Ok(())
}

impl Service {
    pub fn open(
        state: &Path,
        registry: Registry,
        key: SigningKey,
        settings: Settings,
    ) -> Result<Service, StartError> {
        let ledger =
            Ledger::open(&state.join("ledger")).map_err(|e| StartError(format!("ledger: {e}")))?;
        let journal =
            Journal::open(&state.join("journal")).map_err(|e| StartError(e.to_string()))?;
        bound(&registry, &journal.entries().jobs)?;
        recorded(&ledger, &journal.entries().jobs)?;
        let live = registry
            .devices()
            .iter()
            .map(|d| (d.id.clone(), Live::default()))
            .collect();
        Ok(Service {
            ssh: None,
            registry,
            builds: state.join("builds"),
            approved: state.join("approved"),
            settings,
            inner: Mutex::new(Inner {
                control: Controller::new(key, ledger),
                journal,
                live,
                fatal: None,
                started: false,
                stop: false,
                flights: BTreeSet::new(),
            }),
            wake: Condvar::new(),
        })
    }

    pub fn with_lab_install_ssh(
        mut self,
        endpoint: Endpoint,
        approver: bootctl::confirm::VerifyingKey,
        sequence: u64,
    ) -> Result<Self, StartError> {
        if self.registry.devices().len() != 1 || sequence == 0 || !endpoint.is_loopback() {
            return Err(StartError("lab SSH requires one simulated device, a loopback endpoint and a positive approval sequence".into()));
        }
        let invalid = || StartError("lab SSH requires matching signed approval".into());
        let list = carried(&self.approved)
            .map_err(|_| invalid())?
            .ok_or_else(invalid)?;
        let approved = Approved::open(&approver, &list).map_err(|_| invalid())?;
        let device = &self.registry.devices()[0];
        if approved.sequence != sequence
            || !self.registry.matches_approval(device, &approved.builds)
        {
            return Err(invalid());
        }
        {
            let inner = self.lock();
            for job in &inner.journal.entries().jobs {
                if let Some(attempt) = attempts(&inner.control, device).nth(job.attempts_before)
                    && self
                        .registry
                        .build(device, &job.version)
                        .is_none_or(|build| build.package.identity != attempt.order.build)
                {
                    return Err(invalid());
                }
            }
        }
        self.ssh = Some(SshInstall {
            control: None,
            endpoint,
            approved,
            list,
        });
        Ok(self)
    }

    pub fn with_lab_control_ssh(mut self, endpoint: Endpoint) -> Result<Self, StartError> {
        let ssh = self
            .ssh
            .as_mut()
            .ok_or_else(|| StartError("lab control requires lab install SSH".into()))?;
        if !ssh.endpoint.separate_control(&endpoint).unwrap_or(false) {
            return Err(StartError(
                "lab control requires a separate identity and loopback port with the same host pin"
                    .into(),
            ));
        }
        ssh.control = Some(Arc::new(endpoint));
        Ok(self)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    pub fn start(self: &Arc<Self>) -> Vec<JoinHandle<()>> {
        {
            let mut inner = self.lock();
            if inner.started || inner.stop || inner.fatal.is_some() {
                return Vec::new();
            }
            inner.started = true;
        }
        self.registry
            .devices()
            .iter()
            .cloned()
            .map(|device| {
                let service = Arc::clone(self);
                thread::spawn(move || service.work(&device))
            })
            .collect()
    }

    pub fn stop(&self) {
        self.lock().stop = true;
        self.wake.notify_all();
    }

    pub fn wait_for_stop(&self) -> Option<String> {
        let mut inner = self.lock();
        while !inner.stop && inner.fatal.is_none() {
            inner = self.wake.wait(inner).unwrap();
        }
        inner.fatal.clone()
    }

    fn fail(&self, inner: &mut Inner, why: String) {
        inner.fatal.get_or_insert(why);
        self.wake.notify_all();
    }

    fn save(&self, inner: &mut Inner, change: impl FnOnce(&mut Entries)) -> Result<(), Denied> {
        inner.journal.update(change).map_err(|e| {
            self.fail(inner, e.to_string());
            Denied::Stopped
        })
    }

    fn repeated(
        inner: &Inner,
        request: &str,
        op: Op,
        device: &str,
        version: Option<&str>,
    ) -> Result<bool, Denied> {
        let entries = inner.journal.entries();
        let earlier = entries
            .jobs
            .iter()
            .map(|j| (&j.request, j.op, &j.device, &j.version))
            .chain(
                entries
                    .done
                    .iter()
                    .map(|d| (&d.request, d.op, &d.device, &d.version)),
            )
            .find(|(r, ..)| *r == request);
        match earlier {
            None => Ok(false),
            Some((_, o, d, v)) if o == op && d == device && version.is_none_or(|w| w == v) => {
                Ok(true)
            }
            Some(_) => Err(Denied::RequestReused),
        }
    }

    fn admit(
        &self,
        request: &str,
        op: Op,
        device: &str,
        version: Option<&str>,
    ) -> Result<(MutexGuard<'_, Inner>, &Device, bool), Denied> {
        if !is_request(request) {
            return Err(Denied::Malformed);
        }
        let device = self.registry.device(device).ok_or(Denied::UnknownDevice)?;
        let inner = self.lock();
        if inner.stop || inner.fatal.is_some() {
            return Err(Denied::Stopped);
        }
        let repeated = Service::repeated(&inner, request, op, &device.id, version)?;
        Ok((inner, device, repeated))
    }

    fn accept(
        &self,
        mut inner: MutexGuard<'_, Inner>,
        device: &Device,
        request: &str,
        op: Op,
        version: &str,
    ) -> Result<(), Denied> {
        let build = self
            .registry
            .build(device, version)
            .ok_or(Denied::UnknownBuild)?;
        if inner.journal.entries().job(&device.id).is_some() {
            return Err(Denied::Busy);
        }
        if let Err(e) = inner
            .control
            .admissible(&device.key, &build.package.identity)
        {
            return Err(refusal(&e).unwrap_or(Denied::UnknownBuild));
        }
        let running = inner.live[&device.id].seen.map(|s| *s.running.build());
        if running == Some(build.package.identity) {
            return Err(Denied::AlreadyRunning);
        }
        let job = Job {
            device: device.id.clone(),
            key: device.key,
            request: request.to_owned(),
            op,
            version: version.to_owned(),
            build: build.package.identity,
            attempts_before: attempts(&inner.control, device).count(),
            from: None,
            sent: false,
        };
        self.save(&mut inner, |e| e.jobs.push(job))?;
        self.wake.notify_all();
        Ok(())
    }

    pub fn install(&self, request: &str, device: &str, version: &str) -> Result<(), Denied> {
        let (inner, device, repeated) = self.admit(request, Op::Install, device, Some(version))?;
        if repeated {
            return Ok(());
        }
        self.accept(inner, device, request, Op::Install, version)
    }

    pub fn rollback(&self, request: &str, device: &str) -> Result<(), Denied> {
        self.roll_back(request, device, None)
    }

    pub fn rollback_expecting(
        &self,
        request: &str,
        device: &str,
        expected: &str,
    ) -> Result<(), Denied> {
        if !is_name(expected) {
            return Err(Denied::Malformed);
        }
        self.roll_back(request, device, Some(expected))
    }

    fn roll_back(&self, request: &str, device: &str, expected: Option<&str>) -> Result<(), Denied> {
        let (inner, device, repeated) = self.admit(request, Op::Rollback, device, expected)?;
        if repeated {
            return Ok(());
        }
        if inner.journal.entries().job(&device.id).is_some() {
            return Err(Denied::Busy);
        }
        let version = self
            .offered_rollback(&inner, device)
            .ok_or(Denied::NothingToRollBackTo)?;
        if expected.is_some_and(|name| name != version) {
            return Err(Denied::RollbackTargetChanged);
        }
        self.accept(inner, device, request, Op::Rollback, &version)
    }

    pub fn abandon(&self, request: &str, device: &str, job: &str) -> Result<(), Denied> {
        if !is_request(job) {
            return Err(Denied::Malformed);
        }
        let deadline = Instant::now() + DISPATCH_WAIT;
        let (mut inner, device) = loop {
            let (inner, device, repeated) = self.admit(request, Op::Abandon, device, Some(job))?;
            if repeated {
                return Ok(());
            }
            let open = inner.journal.entries().job(&device.id);
            if open.is_none_or(|j| j.request != job) {
                return Err(Denied::NotInTrial);
            }
            if !inner.flights.contains(&device.id) {
                break (inner, device);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Denied::Busy);
            }
            drop(self.wake.wait_timeout(inner, left).unwrap());
        };
        match inner.control.abandon(&device.key) {
            Ok(()) => {}
            Err(ControlError::NoAttempt) => return Err(Denied::NotInTrial),
            Err(e) => {
                self.fail(&mut inner, e.to_string());
                return Err(Denied::Stopped);
            }
        }
        self.record(&mut inner, device, request, Op::Abandon, job)
    }

    pub fn allow_retry(&self, request: &str, device: &str, version: &str) -> Result<(), Denied> {
        let (mut inner, device, repeated) =
            self.admit(request, Op::AllowRetry, device, Some(version))?;
        if repeated {
            return Ok(());
        }
        let build = self
            .registry
            .build(device, version)
            .ok_or(Denied::UnknownBuild)?;
        match inner.control.allow_retry(&build.package.identity) {
            Ok(()) => {}
            Err(ControlError::NoAttempt) => return Err(Denied::NotFailed),
            Err(e) => {
                self.fail(&mut inner, e.to_string());
                return Err(Denied::Stopped);
            }
        }
        self.record(&mut inner, device, request, Op::AllowRetry, version)
    }

    fn record(
        &self,
        inner: &mut Inner,
        device: &Device,
        request: &str,
        op: Op,
        version: &str,
    ) -> Result<(), Denied> {
        let done = Done {
            device: device.id.clone(),
            request: request.to_owned(),
            op,
            version: version.to_owned(),
            error: None,
        };
        self.save(inner, |e| e.finish(done))?;
        self.wake.notify_all();
        Ok(())
    }

    pub fn progress(&self, request: &str) -> Option<Progress> {
        let inner = self.lock();
        let entries = inner.journal.entries();
        if entries.jobs.iter().any(|j| j.request == request) {
            return Some(Progress::Open);
        }
        let done = entries.done.iter().find(|d| d.request == request)?;
        Some(Progress::Finished(done.error.clone()))
    }

    fn offered_rollback(&self, inner: &Inner, device: &Device) -> Option<String> {
        let running = inner.live[&device.id].seen.map(|s| *s.running.build());
        rollback_target(
            inner
                .journal
                .entries()
                .previous
                .get(&device.id)
                .map(String::as_str),
            running.as_ref(),
            |version| {
                self.registry
                    .build(device, version)
                    .map(|b| b.package.identity)
            },
        )
        .map(str::to_owned)
    }

    pub fn status(&self) -> Vec<DeviceStatus> {
        let inner = self.lock();
        let entries = inner.journal.entries();
        self.registry
            .devices()
            .iter()
            .map(|d| {
                let live = &inner.live[&d.id];
                let last = entries
                    .done
                    .iter()
                    .rfind(|x| x.device == d.id && x.op.is_update())
                    .cloned();
                let trials = Trials::tally(attempts(&inner.control, d));
                let latest = trials.latest;
                let job = entries.job(&d.id);
                let outcome = latest.map(|a| a.outcome);
                let running = live
                    .seen
                    .and_then(|s| self.registry.version_of(d, s.running.build()));
                DeviceStatus {
                    id: d.id.clone(),
                    reachable: live.reachable,
                    seen: live.seen,
                    running: running.map(str::to_owned),
                    offer: d.offer.clone(),
                    versions: d.versions.clone(),
                    blocked: d
                        .versions
                        .iter()
                        .filter(|v| {
                            self.registry
                                .build(d, v)
                                .is_some_and(|b| inner.control.build_failed(&b.package.identity))
                        })
                        .cloned()
                        .collect(),
                    previous: self.offered_rollback(&inner, d),
                    job: job.cloned(),
                    trial_open: outcome == Some(Outcome::Started),
                    last_trial_refusal: latest.and_then(|a| a.reported_refusal),
                    note: live.note.clone(),
                    reverted: trials.reverted(last.as_ref(), job),
                    last,
                }
            })
            .collect()
    }

    fn work(&self, device: &Device) {
        let timeout = self.settings.link_timeout;
        let link = match self.ssh.as_ref().and_then(|s| s.control.as_ref()) {
            Some(control) => Link::lab_ssh(Arc::clone(control), timeout),
            None => Link::new(device.transport.clone(), timeout),
        };
        let mut current: Option<(String, Instant)> = None;
        loop {
            let job = {
                let inner = self.lock();
                if inner.stop || inner.fatal.is_some() {
                    return;
                }
                inner.journal.entries().job(&device.id).cloned()
            };
            let result = match &job {
                None => {
                    current = None;
                    self.observe(device, &link, true).map(drop)
                }
                Some(job) => {
                    if current.as_ref().is_none_or(|(r, _)| *r != job.request) {
                        current = Some((job.request.clone(), Instant::now()));
                    }
                    let since = current.as_ref().map_or_else(Instant::now, |(_, t)| *t);
                    self.advance(device, &link, job, since)
                }
            };
            let mut inner = self.lock();
            if let Err(Fatal(why)) = result {
                self.fail(&mut inner, why);
                return;
            }
            let pause = match inner.journal.entries().job(&device.id) {
                Some(next) if job.as_ref() == Some(next) => self.settings.step,
                Some(_) => continue,
                None => self.settings.idle,
            };
            let before = job.map(|j| j.request);
            let _unused = self
                .wake
                .wait_timeout_while(inner, pause, |i| {
                    let open = i.journal.entries().job(&device.id).map(|j| &j.request);
                    !i.stop && i.fatal.is_none() && (open.is_none() || open == before.as_ref())
                })
                .unwrap();
        }
    }

    fn note(&self, device: &Device, note: Option<String>) {
        if let Some(live) = self.lock().live.get_mut(&device.id) {
            live.note = note;
        }
    }

    fn heard(&self, device: &Device, reachable: bool) {
        if let Some(live) = self.lock().live.get_mut(&device.id) {
            live.reachable = reachable;
        }
    }

    fn statement(
        &self,
        device: &Device,
        link: &Link,
    ) -> Result<Result<[u8; SIGNED_STATEMENT_BYTES], LinkError>, Fatal> {
        let nonce = self.lock().control.query(&device.key, Instant::now())?;
        let answer = link.statement(&nonce);
        self.heard(device, !matches!(answer, Err(LinkError::Silent)));
        Ok(answer)
    }

    fn observe(&self, device: &Device, link: &Link, monitor: bool) -> Result<Option<Seen>, Fatal> {
        let signed = match self.statement(device, link)? {
            Ok(s) => s,
            Err(e) => {
                self.note(device, Some(describe(&e)));
                return Ok(None);
            }
        };
        let mut inner = self.lock();
        let seen = if monitor {
            inner.control.monitor(&device.key, &signed, Instant::now())
        } else {
            inner
                .control
                .observe(&device.key, &signed, Instant::now())
                .map(|seen| (seen, None))
        };
        let live = inner.live.entry(device.id.clone()).or_default();
        match seen {
            Ok((seen, mismatch)) => {
                live.seen = Some(seen);
                live.note = mismatch.map(|item| format!("statement_refused:Mismatch({item:?})"));
                Ok(Some(seen))
            }
            Err(e) if storage(&e) => {
                self.fail(&mut inner, e.to_string());
                Err(e.into())
            }
            Err(e) => {
                live.note = Some(format!("statement_refused:{e:?}"));
                Ok(None)
            }
        }
    }

    fn receive(&self, device: &Device, link: &Link) -> Result<Option<(Reply, BootId)>, Fatal> {
        let signed = match self.statement(device, link)? {
            Ok(s) => s,
            Err(e) => {
                self.note(device, Some(describe(&e)));
                return Ok(None);
            }
        };
        let mut inner = self.lock();
        let reply = inner
            .control
            .receive_with_seen(&device.key, &signed, Instant::now());
        match reply {
            Ok((reply, seen)) => {
                if let Some(live) = inner.live.get_mut(&device.id) {
                    live.seen = Some(seen);
                }
                Ok(Some((reply, *seen.running.boot_id())))
            }
            Err(e) if storage(&e) => Err(e.into()),
            Err(e) => {
                if let Some(live) = inner.live.get_mut(&device.id) {
                    live.note = Some(format!("statement_refused:{e:?}"));
                }
                Ok(None)
            }
        }
    }

    fn advance(
        &self,
        device: &Device,
        link: &Link,
        job: &Job,
        since: Instant,
    ) -> Result<(), Fatal> {
        let own = {
            let inner = self.lock();
            attempts(&inner.control, device)
                .nth(job.attempts_before)
                .copied()
        };
        let step = match own.map(|a| a.outcome) {
            None => self.prepare(device, link, job, since)?,
            Some(Outcome::Started) => match own {
                Some(a) => self.follow(device, link, &a.order, job)?,
                None => Step::Again,
            },
            Some(Outcome::Committed) => Step::Finish(None),
            Some(Outcome::NotStarted) => Step::Finish(Some("trial_not_started".to_owned())),
            Some(Outcome::Failed | Outcome::RetryAllowed) => {
                Step::Finish(Some("trial_failed".to_owned()))
            }
        };
        let Step::Finish(error) = step else {
            return Ok(());
        };
        self.observe(device, link, false)?;
        let done = Done {
            device: device.id.clone(),
            request: job.request.clone(),
            op: job.op,
            version: job.version.clone(),
            error,
        };
        self.lock().journal.update(|e| {
            let from = e
                .job(&device.id)
                .and_then(|j| j.from.as_ref().map(|(version, _)| version.clone()));
            let mut done = done;
            let abandoned = e
                .done
                .iter()
                .any(|d| d.op == Op::Abandon && d.version == done.request);
            if done.error.is_some() && abandoned {
                done.error = Some("abandoned".to_owned());
            }
            if done.error.as_deref() == Some("trial_not_started") && job.op == Op::Install {
                e.previous.insert(device.id.clone(), job.version.clone());
            }
            if done.error.is_none() {
                match from {
                    Some(v) => e.previous.insert(device.id.clone(), v),
                    None => e.previous.remove(&device.id),
                };
            }
            e.finish(done);
        })?;
        self.wake.notify_all();
        Ok(())
    }

    fn approval_current(&self) -> bool {
        self.ssh
            .as_ref()
            .is_none_or(|ssh| matches!(carried(&self.approved), Ok(Some(list)) if list == ssh.list))
    }

    fn prepare(
        &self,
        device: &Device,
        link: &Link,
        job: &Job,
        since: Instant,
    ) -> Result<Step, Fatal> {
        let failed = |why: String| Ok(Step::Finish(Some(why)));
        if job.sent {
            return failed("transfer_unknown".to_owned());
        }
        let late = since.elapsed() >= self.settings.prepare_limit;
        let Some(build) = self.registry.build(device, &job.version) else {
            return failed("unknown_build".to_owned());
        };
        let Some(seen) = self.observe(device, link, true)? else {
            return if late {
                failed("device_silent".to_owned())
            } else {
                Ok(Step::Again)
            };
        };
        if self.lock().control.build_failed(&build.package.identity) {
            return failed(Denied::BuildFailed.code().to_owned());
        }
        let running = &seen.running;
        if seen.undecided {
            self.note(device, Some("record_undecided".to_owned()));
            return if late {
                failed("device_undecided".to_owned())
            } else {
                Ok(Step::Again)
            };
        }
        if !seen.committed {
            return failed("device_not_committed".to_owned());
        }
        if *running.build() == build.package.identity {
            return failed("already_running".to_owned());
        }
        let boot = running.boot();
        let slot = boot.slot.other();
        let from_boot = running.boot_id();
        if let Some(ssh) = &self.ssh
            && (!self.approval_current()
                || !ssh
                    .approved
                    .builds
                    .by_fit(&running.build().fit_sha256)
                    .is_some_and(|p| p.identity == *running.build()))
        {
            return failed("approval_not_available".to_owned());
        }
        let answer = if boot.reason == BootReason::Trial {
            link.reboot(from_boot).map(|()| None)
        } else if job.op == Op::Rollback {
            if let Departure::Blocked =
                self.depart(device, job, running.build(), &build.package.identity)?
            {
                return failed(Denied::BuildFailed.code().to_owned());
            }
            link.retained(from_boot, slot, &build.package.identity)
                .map(Some)
        } else if let Some(ssh) = &self.ssh {
            let Some(seq) = seen.current_seq else {
                return failed("device_undecided".to_owned());
            };
            let request = bootctl::install::Install {
                boot_id: *from_boot,
                slot,
                seq,
                approval_sequence: ssh.approved.sequence,
                package: build.package,
            };
            let Ok(prepared) = Prepared::open(&request, &self.builds) else {
                return failed("build_not_available".to_owned());
            };
            if !self.approval_current() {
                return failed("approval_not_available".to_owned());
            }
            if let Departure::Blocked =
                self.depart(device, job, running.build(), &build.package.identity)?
            {
                return failed(Denied::BuildFailed.code().to_owned());
            }
            match ssh.endpoint.install(prepared) {
                Ok(seq) => Ok(Some(seq)),
                Err(_) => return failed("transfer_unknown".to_owned()),
            }
        } else {
            let Ok(mut sources) = Sources::open(&self.builds, &build.package) else {
                return failed("build_not_available".to_owned());
            };
            let Ok(list) = carried(&self.approved) else {
                return failed("approval_not_available".to_owned());
            };
            match list.map_or(Ok(()), |l| link.approve(&l)) {
                Ok(()) => {}
                Err(LinkError::Refused(why)) => return failed(format!("device_refused:{why}")),
                Err(LinkError::Silent | LinkError::Uncertain(_)) if late => {
                    return failed("device_silent".to_owned());
                }
                Err(LinkError::Silent | LinkError::Uncertain(_)) => return Ok(Step::Again),
            }
            let Departure::Ready(kept) =
                self.depart(device, job, running.build(), &build.package.identity)?
            else {
                return failed(Denied::BuildFailed.code().to_owned());
            };
            match link.install(from_boot, slot, &build.package, &mut sources) {
                Ok(seq) => Ok(Some(seq)),
                Err(InstallError::Unknown) => return failed("transfer_unknown".to_owned()),
                Err(InstallError::Refused(why)) => Err(LinkError::Refused(why)),
                Err(InstallError::NotStarted(why)) => {
                    if let Some(kept) = kept {
                        self.lock().journal.update(|e| {
                            e.previous.insert(device.id.clone(), kept);
                        })?;
                    }
                    Err(LinkError::Refused(why))
                }
            }
        };
        let seq = match answer {
            Ok(Some(seq)) => seq,
            Err(LinkError::Refused(why)) => return failed(format!("device_refused:{why}")),
            Ok(None) | Err(LinkError::Silent | LinkError::Uncertain(_)) if late => {
                return failed("device_silent".to_owned());
            }
            Ok(None) | Err(LinkError::Silent | LinkError::Uncertain(_)) => {
                return Ok(Step::Again);
            }
        };
        if !self.approval_current() {
            return failed("approval_not_available".to_owned());
        }
        let order = Order {
            device: device.key,
            from_boot: *running.boot_id(),
            slot,
            seq,
            build: build.package.identity,
        };
        let begun = self.lock().control.begin(&order);
        match begun {
            Ok(()) => {}
            Err(e) if storage(&e) => return Err(e.into()),
            Err(e) => {
                let code = refusal(&e).map_or("not_admissible", Denied::code);
                return failed(code.to_owned());
            }
        }
        self.demand(device, link, &order, job)?;
        Ok(Step::Again)
    }

    fn depart(
        &self,
        device: &Device,
        job: &Job,
        running: &BuildIdentity,
        target: &BuildIdentity,
    ) -> Result<Departure, Fatal> {
        let mut inner = self.lock();
        if let Some(why) = &inner.fatal {
            return Err(Fatal(why.clone()));
        }
        if inner.control.build_failed(target) {
            return Ok(Departure::Blocked);
        }
        let from = self
            .registry
            .version_of(device, running)
            .map(|version| (version.to_owned(), *running));
        let mut kept = None;
        inner.journal.update(|e| {
            let sends = job.op == Op::Install;
            if sends {
                kept = e.previous.remove(&device.id);
            }
            if let Some(j) = e.jobs.iter_mut().find(|j| j.request == job.request) {
                j.from = from;
                j.sent = sends;
            }
        })?;
        Ok(Departure::Ready(kept))
    }

    fn approval_ready(&self, device: &Device) -> bool {
        if self.approval_current() {
            return true;
        }
        self.note(device, Some("approval_not_available".to_owned()));
        false
    }

    fn running(&self) -> bool {
        let inner = self.lock();
        !inner.stop && inner.fatal.is_none()
    }

    fn reserve<'a>(&'a self, device: &'a Device, order: &Order, job: &Job) -> Option<Flight<'a>> {
        let mut inner = self.lock();
        if inner.stop || inner.fatal.is_some() {
            return None;
        }
        let open = inner
            .journal
            .entries()
            .job(&device.id)
            .is_some_and(|j| j.request == job.request);
        let started = attempts(&inner.control, device)
            .nth(job.attempts_before)
            .is_some_and(|a| a.outcome == Outcome::Started && a.order == *order);
        if !open || !started || !inner.flights.insert(device.id.clone()) {
            return None;
        }
        Some(Flight {
            service: self,
            device: &device.id,
        })
    }

    fn dispatched<T>(
        &self,
        device: &Device,
        order: &Order,
        job: &Job,
        send: impl FnOnce() -> T,
    ) -> Option<T> {
        let _flight = self.reserve(device, order, job)?;
        Some(send())
    }

    fn commit(
        &self,
        device: &Device,
        order: &Order,
        job: &Job,
        reach: impl FnOnce() -> bool,
        confirm: impl FnOnce() -> Result<(), LinkError>,
    ) -> Option<Result<(), LinkError>> {
        if !self.approval_ready(device) {
            return None;
        }
        self.dispatched(device, order, job, || {
            if !reach() {
                self.note(device, Some("commit_unreachable".to_owned()));
                return None;
            }
            (self.approval_ready(device) && self.running()).then(confirm)
        })
        .flatten()
    }

    fn demand(&self, device: &Device, link: &Link, order: &Order, job: &Job) -> Result<(), Fatal> {
        if !self.approval_ready(device) {
            return Ok(());
        }
        let Some(Err(error)) = self.dispatched(device, order, job, || {
            link.try_slot(order, job.op == Op::Rollback)
        }) else {
            return Ok(());
        };
        self.note(device, Some(format!("trial_{}", describe(&error))));
        if let LinkError::Refused(reason) = &error
            && reason != "busy"
            && reason != "another-boot"
            && let Ok(signed) = self.statement(device, link)?
        {
            let mut inner = self.lock();
            if let Err(e) = inner.control.record_refusal_with_reason(
                order,
                &signed,
                Instant::now(),
                Some(reason),
            ) && storage(&e)
            {
                self.fail(&mut inner, e.to_string());
                return Err(e.into());
            }
        }
        Ok(())
    }

    fn start_committed(
        &self,
        device: &Device,
        link: &Link,
        order: &Order,
        job: &Job,
    ) -> Result<(), Fatal> {
        let Some(seen) = self.observe(device, link, false)? else {
            return Ok(());
        };
        let boot = seen.running.boot();
        let by_itself = matches!(
            boot.reason,
            BootReason::Normal | BootReason::TrialFailed | BootReason::TrialLoadFailed
        );
        let mut note = "committed_slot_not_running".to_owned();
        if by_itself
            && !seen.committed
            && !seen.undecided
            && let Some(Err(e)) =
                self.dispatched(device, order, job, || link.reboot(seen.running.boot_id()))
        {
            note = format!("reboot_{}", describe(&e));
        }
        self.note(device, Some(note));
        Ok(())
    }

    fn follow(
        &self,
        device: &Device,
        link: &Link,
        order: &Order,
        job: &Job,
    ) -> Result<Step, Fatal> {
        let Some((reply, boot_id)) = self.receive(device, link)? else {
            return Ok(Step::Again);
        };
        match reply {
            Reply::NotYet => {
                self.demand(device, link, order, job)?;
                Ok(Step::Again)
            }
            Reply::Confirm(confirmation) => {
                let sent = self.commit(
                    device,
                    order,
                    job,
                    || link.reach(&boot_id),
                    || link.confirm(&confirmation),
                );
                if let Some(sent) = sent {
                    self.note(
                        device,
                        sent.err().map(|e| format!("commit_{}", describe(&e))),
                    );
                }
                Ok(Step::Again)
            }
            Reply::Undecided => {
                self.observe(device, link, false)?;
                self.note(device, Some("commit_undecided".to_owned()));
                Ok(Step::Again)
            }
            Reply::CommittedNotRunning => {
                self.start_committed(device, link, order, job)?;
                Ok(Step::Again)
            }
            Reply::Committed => Ok(Step::Finish(None)),
            Reply::Failed => Ok(Step::Finish(Some("trial_failed".to_owned()))),
        }
    }
}

fn describe(e: &LinkError) -> String {
    match e {
        LinkError::Silent => "device_silent".to_owned(),
        LinkError::Refused(why) => format!("device_refused:{why}"),
        LinkError::Uncertain(why) => format!("outcome_uncertain:{why}"),
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Barrier, mpsc};

    use bootctl::confirm::SigningKey;
    use bootctl::identity::{SystemId, hex};
    use bootctl::slot::Slot;

    use super::*;
    use crate::registry::HEADER;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    fn request() -> String {
        format!("{:032x}", NEXT.fetch_add(1, Ordering::SeqCst))
    }

    fn identity(n: u8) -> BuildIdentity {
        BuildIdentity {
            fit_sha256: [n; 32],
            system: SystemId {
                bytes: 8192,
                sha256: [n + 1; 32],
            },
        }
    }

    struct Fixture {
        dir: PathBuf,
        service: Arc<Service>,
    }

    impl Fixture {
        fn new() -> Fixture {
            Fixture::with_devices("")
        }

        fn with_devices(more: &str) -> Fixture {
            let dir =
                env::temp_dir().join(format!("ota-flight-{}-{}", std::process::id(), request()));
            fs::create_dir(&dir).unwrap();
            Ledger::create(&dir.join("ledger")).unwrap();
            Journal::create(&dir.join("journal")).unwrap();
            let key = hex(&SigningKey::from_bytes(&[1; 32]).verifying_key().to_bytes());
            let build = |version: &str, n: u8| {
                format!(
                    "build {version} 100 {} 8192 {}\n",
                    hex(&[n; 32]),
                    hex(&[n + 1; 32])
                )
            };
            let text = format!(
                "{HEADER}\n{}{}device one {key} simulation:/flights/one 1.1 1.0,1.1\n{more}",
                build("1.0", 1),
                build("1.1", 3),
            );
            let registry = Registry::parse(&text).unwrap();
            let key = SigningKey::from_bytes(&[7; 32]);
            let service = Service::open(&dir, registry, key, Settings::default()).unwrap();
            Fixture {
                dir,
                service: Arc::new(service),
            }
        }

        fn trial(&self) -> (&Device, Order, Job) {
            let device = self.service.registry.device("one").unwrap();
            let order = Order {
                device: device.key,
                from_boot: [5; 16],
                slot: Slot::B,
                seq: 1,
                build: identity(3),
            };
            let job = Job {
                device: "one".to_owned(),
                key: device.key,
                request: request(),
                op: Op::Install,
                version: "1.1".to_owned(),
                build: identity(3),
                attempts_before: 0,
                from: None,
                sent: true,
            };
            let mut inner = self.service.lock();
            inner.control.begin(&order).unwrap();
            assert!(inner.journal.update(|e| e.jobs.push(job.clone())).is_ok());
            drop(inner);
            (device, order, job)
        }

        fn latest(&self, device: &Device) -> Outcome {
            let inner = self.service.lock();
            attempts(&inner.control, device).last().unwrap().outcome
        }

        fn results(&self, request: &str) -> usize {
            let inner = self.service.lock();
            let entries = inner.journal.entries();
            entries.done.iter().filter(|d| d.request == request).count()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _removed = fs::remove_dir_all(&self.dir);
        }
    }

    struct Held {
        arrived: mpsc::Receiver<()>,
        resume: mpsc::Sender<()>,
    }

    impl Held {
        fn wait(&self) {
            self.arrived
                .recv_timeout(Duration::from_secs(30))
                .expect("the dispatch never started");
        }

        fn release(&self) {
            self.resume.send(()).unwrap();
        }
    }

    fn parked() -> (impl FnOnce() + Send, Held) {
        let (arrive, arrived) = mpsc::channel();
        let (resume, resumed) = mpsc::channel::<()>();
        let park = move || {
            arrive.send(()).unwrap();
            let _released = resumed.recv_timeout(Duration::from_secs(30));
        };
        (park, Held { arrived, resume })
    }

    fn two_devices() -> Fixture {
        let key = hex(&SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes());
        Fixture::with_devices(&format!(
            "device two {key} simulation:/flights/two 1.1 1.0,1.1\n"
        ))
    }

    fn joined(workers: Vec<JoinHandle<()>>) -> usize {
        let count = workers.len();
        for worker in workers {
            worker.join().unwrap();
        }
        count
    }

    #[test]
    fn concurrent_starts_spawn_one_worker_per_device() {
        const CALLERS: usize = 8;
        let f = two_devices();
        let barrier = Barrier::new(CALLERS);
        let started: Vec<Vec<JoinHandle<()>>> = thread::scope(|s| {
            let callers: Vec<_> = (0..CALLERS)
                .map(|_| {
                    s.spawn(|| {
                        barrier.wait();
                        f.service.start()
                    })
                })
                .collect();
            callers.into_iter().map(|c| c.join().unwrap()).collect()
        });
        f.service.stop();
        assert_eq!(joined(started.into_iter().flatten().collect()), 2);
    }

    #[test]
    fn a_second_start_spawns_nothing() {
        let f = two_devices();
        let first = f.service.start();
        let second = f.service.start();
        f.service.stop();
        assert_eq!(joined(first), 2);
        assert_eq!(joined(second), 0);
    }

    #[test]
    fn a_never_started_service_spawns_nothing_after_a_stop() {
        let f = two_devices();
        f.service.stop();
        assert_eq!(joined(f.service.start()), 0);
    }

    #[test]
    fn nothing_is_spawned_after_a_fatal_error() {
        let f = two_devices();
        let mut inner = f.service.lock();
        f.service.fail(&mut inner, "the journal failed".to_owned());
        drop(inner);
        assert_eq!(joined(f.service.start()), 0);
    }

    #[test]
    fn only_the_current_job_with_its_own_started_order_may_dispatch() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let sends = |o: &Order, j: &Job| f.service.dispatched(device, o, j, || ()).is_some();
        assert!(sends(&order, &job));
        assert!(!sends(&Order { seq: 2, ..order }, &job));
        assert!(!sends(
            &Order {
                slot: Slot::A,
                ..order
            },
            &job
        ));
        let other = Job {
            request: request(),
            ..job.clone()
        };
        assert!(!sends(&order, &other));
        let earlier = Job {
            attempts_before: 1,
            ..job.clone()
        };
        assert!(!sends(&order, &earlier));
        assert!(sends(&order, &job));
    }

    #[test]
    fn a_second_dispatch_on_a_device_is_refused_and_leaves_the_first_reserved() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let service = &f.service;
        thread::scope(|s| {
            let (park, held) = parked();
            s.spawn(|| service.dispatched(device, &order, &job, park));
            held.wait();
            let ran = AtomicBool::new(false);
            let second = service.dispatched(device, &order, &job, || {
                ran.store(true, Ordering::SeqCst);
            });
            assert_eq!(second, None);
            assert!(!ran.load(Ordering::SeqCst));
            let abandoned = service.abandon(&request(), "one", &job.request);
            assert_eq!(abandoned, Err(Denied::Busy));
            assert_eq!(f.latest(device), Outcome::Started);
            held.release();
        });
        assert_eq!(f.service.abandon(&request(), "one", &job.request), Ok(()));
        assert_eq!(f.latest(device), Outcome::Failed);
    }

    #[test]
    fn nothing_is_dispatched_after_a_stop() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        f.service.stop();
        assert_eq!(f.service.dispatched(device, &order, &job, || ()), None);
        assert!(f.service.lock().flights.is_empty());
    }

    #[test]
    fn nothing_is_dispatched_after_a_fatal_error() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let mut inner = f.service.lock();
        f.service.fail(&mut inner, "the journal failed".to_owned());
        drop(inner);
        assert_eq!(f.service.dispatched(device, &order, &job, || ()), None);
        assert!(f.service.lock().flights.is_empty());
    }

    #[test]
    fn a_stop_ends_the_wait_of_an_abandon() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let service = &f.service;
        thread::scope(|s| {
            let (park, held) = parked();
            s.spawn(|| service.dispatched(device, &order, &job, park));
            held.wait();
            let waiting = s.spawn(|| service.abandon(&request(), "one", &job.request));
            thread::sleep(Duration::from_millis(200));
            assert!(!waiting.is_finished());
            service.stop();
            assert_eq!(waiting.join().unwrap(), Err(Denied::Stopped));
            held.release();
        });
        assert_eq!(f.latest(device), Outcome::Started);
    }

    #[test]
    fn identical_abandons_waiting_together_record_one_result() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let service = &f.service;
        let same = request();
        thread::scope(|s| {
            let (park, held) = parked();
            s.spawn(|| service.dispatched(device, &order, &job, park));
            held.wait();
            let waiting: Vec<_> = (0..3)
                .map(|_| s.spawn(|| service.abandon(&same, "one", &job.request)))
                .collect();
            thread::sleep(Duration::from_millis(200));
            assert!(waiting.iter().all(|w| !w.is_finished()));
            held.release();
            for w in waiting {
                assert_eq!(w.join().unwrap(), Ok(()));
            }
        });
        assert_eq!(f.results(&same), 1);
        assert_eq!(f.latest(device), Outcome::Failed);
    }

    #[test]
    fn a_panicking_dispatch_releases_its_reservation() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            f.service
                .dispatched(device, &order, &job, || panic!("the send failed"))
        }));
        assert!(panicked.is_err());
        let started = Instant::now();
        assert_eq!(f.service.abandon(&request(), "one", &job.request), Ok(()));
        assert!(started.elapsed() < DISPATCH_WAIT);
    }

    #[test]
    fn a_hung_reach_holds_the_abandon_back_and_the_confirmation_still_goes_out() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let service = &f.service;
        let again = request();
        thread::scope(|s| {
            let (park, held) = parked();
            let committing = s.spawn(|| {
                let reach = || {
                    park();
                    true
                };
                service.commit(device, &order, &job, reach, || Ok(()))
            });
            held.wait();
            assert_eq!(
                service.abandon(&again, "one", &job.request),
                Err(Denied::Busy)
            );
            assert_eq!(f.latest(device), Outcome::Started);
            held.release();
            assert_eq!(committing.join().unwrap(), Some(Ok(())));
        });
        assert_eq!(f.service.abandon(&again, "one", &job.request), Ok(()));
        assert_eq!(f.results(&again), 1);
        assert_eq!(f.latest(device), Outcome::Failed);
    }

    #[test]
    fn no_confirmation_follows_an_abandon() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        assert_eq!(f.service.abandon(&request(), "one", &job.request), Ok(()));
        let sent = f.service.commit(
            device,
            &order,
            &job,
            || unreachable!("reached after the abandon"),
            || unreachable!("confirmed after the abandon"),
        );
        assert_eq!(sent, None);
    }

    #[test]
    fn an_unreachable_device_is_not_sent_a_confirmation() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let sent = f.service.commit(
            device,
            &order,
            &job,
            || false,
            || unreachable!("confirmed without a reach"),
        );
        assert_eq!(sent, None);
        let note = f.service.status()[0].note.clone();
        assert_eq!(note.as_deref(), Some("commit_unreachable"));
        assert_eq!(f.latest(device), Outcome::Started);
    }

    #[test]
    fn no_confirmation_follows_a_stop_during_the_reach() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let service = &f.service;
        let sent = service.commit(
            device,
            &order,
            &job,
            || {
                service.stop();
                true
            },
            || unreachable!("confirmed after the stop"),
        );
        assert_eq!(sent, None);
    }

    #[test]
    fn no_confirmation_follows_a_fatal_error_during_the_reach() {
        let f = Fixture::new();
        let (device, order, job) = f.trial();
        let service = &f.service;
        let sent = service.commit(
            device,
            &order,
            &job,
            || {
                let mut inner = service.lock();
                service.fail(&mut inner, "the journal failed".to_owned());
                true
            },
            || unreachable!("confirmed after the fatal error"),
        );
        assert_eq!(sent, None);
    }
}
