use std::time::{Duration, Instant};

use bootctl::chosen::BootReason;
use bootctl::confirm::{VerifyingKey, fresh_nonce};
use bootctl::control::Outcome;
use bootctl::identity::BootId;
use bootctl::uboot_ota::{Guard, Statement};

use super::{Denied, Fatal, Inner, Service, attempts, describe, retryable};
use crate::boot_ssh::StageFailure;
use crate::link::{Link, LinkError};
use crate::loader::{self, Bundles, Next, Sent, UNKNOWN, Unit, Wire};
use crate::loader_journal::{Done, Job, Op};
use crate::registry::Device;

const STAGES: u32 = 3;
const UNSUPPORTED: [&str; 2] = ["uboot-updates-unsupported", "malformed"];

#[derive(Debug, Default)]
pub(super) struct Heard {
    seen: Option<Statement>,
    asked: Option<Instant>,
    unsupported: Option<BootId>,
    note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LoaderStatus {
    pub running: Option<String>,
    pub slot: Option<char>,
    pub state: Option<String>,
    pub offer: Option<String>,
    pub versions: Vec<String>,
    pub blocked: Vec<String>,
    pub job: Option<Job>,
    pub last: Option<Done>,
    pub note: Option<String>,
}

#[derive(Debug)]
pub(super) struct Run {
    request: String,
    sent: Option<Sent>,
    since: Instant,
    stages: u32,
}

impl Run {
    fn of(job: &Job) -> Run {
        Run {
            request: job.request.clone(),
            sent: job.sent,
            since: Instant::now(),
            stages: 0,
        }
    }

    pub(super) fn follow<'a>(kept: &'a mut Option<Run>, job: &Job) -> &'a mut Run {
        if kept.as_ref().is_some_and(|run| run.request != job.request) {
            *kept = None;
        }
        let run = kept.get_or_insert_with(|| Run::of(job));
        if run.sent != job.sent {
            run.sent = job.sent;
            run.since = Instant::now();
        }
        run
    }
}

enum Turn {
    Wait(String),
    Finish(Option<String>),
}

impl Turn {
    fn failed(code: &str) -> Turn {
        Turn::Finish(Some(code.to_owned()))
    }

    fn after(answer: Result<(), LinkError>) -> Turn {
        match answer {
            Ok(()) => Turn::Wait("uboot_restarting".to_owned()),
            Err(LinkError::Refused(why)) if !retryable(&why) => {
                Turn::Finish(Some(format!("device_refused:{why}")))
            }
            Err(e) => Turn::Wait(describe(&e)),
        }
    }
}

impl Service {
    pub fn with_loaders(mut self, bundles: Bundles) -> Service {
        self.loaders = bundles;
        self
    }

    fn admit_loader(&self, device: &Device, inner: &Inner) -> Result<(), Denied> {
        if inner.busy(&device.id) {
            return Err(Denied::Busy);
        }
        let open = attempts(&inner.control, device).last();
        if open.is_some_and(|a| a.outcome == Outcome::Started) {
            return Err(Denied::AttemptOpen);
        }
        Ok(())
    }

    pub fn install_loader(&self, request: &str, device: &str, version: &str) -> Result<(), Denied> {
        let (mut inner, device, repeated) =
            self.admit(request, Op::Install.name(), device, Some(version))?;
        if repeated {
            return Ok(());
        }
        let bundle = self.loaders.named(version).ok_or(Denied::UnknownBuild)?;
        self.admit_loader(device, &inner)?;
        if inner.loaders.entries().blocked(version) {
            return Err(Denied::BuildFailed);
        }
        if self.running_loader(&inner, device).as_deref() == Some(version) {
            return Err(Denied::AlreadyRunning);
        }
        let job = Job {
            device: device.id.clone(),
            key: device.key,
            request: request.to_owned(),
            version: version.to_owned(),
            id: bundle.manifest.b.id,
            sent: None,
        };
        self.save_loader(&mut inner, |e| e.jobs.push(job))
    }

    pub fn allow_loader_retry(
        &self,
        request: &str,
        device: &str,
        version: &str,
    ) -> Result<(), Denied> {
        let (mut inner, device, repeated) =
            self.admit(request, Op::AllowRetry.name(), device, Some(version))?;
        if repeated {
            return Ok(());
        }
        if self.loaders.named(version).is_none() {
            return Err(Denied::UnknownBuild);
        }
        if !inner.loaders.entries().blocked(version) {
            return Err(Denied::NotFailed);
        }
        let done = Done {
            device: device.id.clone(),
            request: request.to_owned(),
            op: Op::AllowRetry,
            version: version.to_owned(),
            error: None,
        };
        self.save_loader(&mut inner, |e| e.finish(done))
    }

    fn save_loader(
        &self,
        inner: &mut Inner,
        change: impl FnOnce(&mut crate::loader_journal::Entries),
    ) -> Result<(), Denied> {
        if let Err(e) = inner.loaders.update(change) {
            self.fail(inner, e.to_string());
            return Err(Denied::Stopped);
        }
        self.wake.notify_all();
        Ok(())
    }

    fn running_loader(&self, inner: &Inner, device: &Device) -> Option<String> {
        let seen = inner.live[&device.id].loader.seen.as_ref()?;
        loader::running_name(&self.loaders, &seen.status)
    }

    pub(super) fn loader_status(&self, inner: &Inner, device: &Device) -> Option<LoaderStatus> {
        let live = &inner.live[&device.id];
        let heard = &live.loader;
        let entries = inner.loaders.entries();
        let job = entries.job(&device.id);
        let boot = live.seen.map(|s| *s.running.boot_id());
        let unsupported = heard.unsupported.is_some() && heard.unsupported == boot;
        if job.is_none() && (self.loaders.is_empty() || unsupported) {
            return None;
        }
        let status = heard.seen.as_ref().map(|s| &s.status);
        let slot = status.and_then(|s| match s.guard {
            Guard::Stable { slot, .. } | Guard::Trial(slot) => Some(slot),
            _ => None,
        });
        let missing = status
            .is_some_and(|s| loader::copy_missing(&self.loaders, s))
            .then(|| UNKNOWN.to_owned());
        Some(LoaderStatus {
            running: self.running_loader(inner, device),
            slot: slot.map(|slot| slot.letter()),
            state: status.map(|s| s.guard.to_string()),
            offer: self.loaders.offer().map(|b| b.name.clone()),
            versions: self.loaders.names(),
            blocked: self
                .loaders
                .names()
                .into_iter()
                .filter(|v| entries.blocked(v))
                .collect(),
            job: job.cloned(),
            last: entries.last(&device.id).cloned(),
            note: heard.note.clone().or(missing),
        })
    }

    fn note_loader(&self, device: &Device, note: Option<String>) {
        if let Some(live) = self.lock().live.get_mut(&device.id) {
            live.loader.note = note;
        }
    }

    fn ask_loader(
        &self,
        device: &Device,
        unit: &impl Unit,
    ) -> Result<Result<Statement, LinkError>, Fatal> {
        let nonce = fresh_nonce().map_err(|_| Fatal("no randomness".to_owned()))?;
        let answer = unit.statement(&nonce).and_then(|signed| {
            VerifyingKey::from_bytes(&device.key)
                .ok()
                .and_then(|key| Statement::open(&key, &nonce, &signed))
                .ok_or_else(|| LinkError::Uncertain("statement-not-signed".to_owned()))
        });
        let mut inner = self.lock();
        let live = inner.live.entry(device.id.clone()).or_default();
        let boot = live.seen.map(|s| *s.running.boot_id());
        live.loader.asked = Some(Instant::now());
        match &answer {
            Ok(statement) => {
                live.loader.seen = Some(statement.clone());
                live.loader.unsupported = None;
                live.loader.note = None;
            }
            Err(LinkError::Refused(why)) if UNSUPPORTED.contains(&why.as_str()) => {
                live.loader.seen = None;
                live.loader.unsupported = boot;
            }
            Err(e) => live.loader.note = Some(describe(e)),
        }
        Ok(answer)
    }

    pub(super) fn look_at_loader(&self, device: &Device, link: &Link) -> Result<(), Fatal> {
        let Some(install) = self.real.as_ref().and_then(|r| r.devices.get(&device.id)) else {
            return Ok(());
        };
        let due = {
            let inner = self.lock();
            let live = &inner.live[&device.id];
            let heard = &live.loader;
            live.reachable
                && !self.loaders.is_empty()
                && live.seen.is_some_and(|seen| {
                    self.loader_due(heard, seen.running.boot_id(), Instant::now())
                })
        };
        if due {
            let unit = Wire {
                link,
                install: &install.endpoint,
            };
            let _heard = self.ask_loader(device, &unit)?;
        }
        Ok(())
    }

    fn loader_due(&self, heard: &Heard, boot: &BootId, now: Instant) -> bool {
        if heard.unsupported.as_ref() == Some(boot) {
            return false;
        }
        let waited = |limit: Duration| {
            heard
                .asked
                .is_none_or(|asked| now.saturating_duration_since(asked) >= limit)
        };
        match &heard.seen {
            Some(seen) if seen.boot_id == *boot && heard.note.is_none() => {
                waited(self.settings.loader_refresh)
            }
            Some(seen) if seen.boot_id != *boot && heard.note.is_none() => true,
            _ => waited(self.settings.loader_retry),
        }
    }

    pub(super) fn advance_loader(
        &self,
        device: &Device,
        link: &Link,
        job: &Job,
        run: &mut Run,
    ) -> Result<(), Fatal> {
        let Some(real) = self.real.as_ref().and_then(|r| r.devices.get(&device.id)) else {
            return self.end_loader(device, job, Some("unknown_device".to_owned()));
        };
        let unit = Wire {
            link,
            install: &real.endpoint,
        };
        self.step_loader(device, &unit, job, run, || self.settle_os(device, link))
    }

    fn step_loader(
        &self,
        device: &Device,
        unit: &impl Unit,
        job: &Job,
        run: &mut Run,
        settle_os: impl FnOnce() -> Result<Option<String>, Fatal>,
    ) -> Result<(), Fatal> {
        let turn = self.loader_turn(device, unit, job, run, settle_os)?;
        let error = match turn {
            Turn::Wait(note) if run.since.elapsed() < self.settings.loader_limit => {
                self.note_loader(device, Some(note));
                return Ok(());
            }
            Turn::Wait(_) if job.sent.is_some() => Some("trial_unknown".to_owned()),
            Turn::Wait(note) => Some(note),
            Turn::Finish(error) => error,
        };
        self.end_loader(device, job, error)
    }

    fn end_loader(&self, device: &Device, job: &Job, error: Option<String>) -> Result<(), Fatal> {
        self.lock().loaders.update(|e| {
            e.finish(Done {
                device: device.id.clone(),
                request: job.request.clone(),
                op: Op::Install,
                version: job.version.clone(),
                error,
            });
        })?;
        self.wake.notify_all();
        Ok(())
    }

    fn note_sent(&self, job: &Job, sent: Option<Sent>) -> Result<bool, Fatal> {
        let mut inner = self.lock();
        if inner.stop || inner.fatal.is_some() {
            return Ok(false);
        }
        inner.loaders.update(|e| {
            for open in &mut e.jobs {
                if open.request == job.request {
                    open.sent = sent;
                }
            }
        })?;
        Ok(true)
    }

    fn settle_os(&self, device: &Device, link: &Link) -> Result<Option<String>, Fatal> {
        let Some(seen) = self.observe(device, link, true)? else {
            return Ok(Some("device_silent".to_owned()));
        };
        if seen.undecided || !seen.committed {
            return Ok(Some("device_not_committed".to_owned()));
        }
        if seen.running.boot().reason == BootReason::Trial {
            let asked = link.reboot(seen.running.boot_id());
            return Ok(Some(
                asked
                    .err()
                    .map_or_else(|| "device_restarting".to_owned(), |e| describe(&e)),
            ));
        }
        Ok(None)
    }

    fn loader_turn(
        &self,
        device: &Device,
        unit: &impl Unit,
        job: &Job,
        run: &mut Run,
        settle_os: impl FnOnce() -> Result<Option<String>, Fatal>,
    ) -> Result<Turn, Fatal> {
        let bundles = &self.loaders;
        let Some(target) = bundles
            .named(&job.version)
            .filter(|b| b.manifest.b.id == job.id && device.key == job.key)
        else {
            return Ok(Turn::failed(Denied::UnknownBuild.code()));
        };
        let seen = match self.ask_loader(device, unit)? {
            Ok(seen) => seen,
            Err(LinkError::Refused(why)) if job.sent.is_none() && !retryable(&why) => {
                return Ok(Turn::Finish(Some(format!("device_refused:{why}"))));
            }
            Err(e) => return Ok(Turn::Wait(describe(&e))),
        };
        match loader::next(&seen, target, bundles, job.sent.as_ref()) {
            Next::Wait(why) => Ok(Turn::Wait(match &seen.status.guard {
                Guard::None(reason) => format!("{why}:{reason}"),
                _ => why.to_owned(),
            })),
            Next::Finish(error) => Ok(Turn::Finish(error.map(str::to_owned))),
            Next::Stage => {
                if let Some(wait) = settle_os()? {
                    return Ok(Turn::Wait(wait));
                }
                if run.stages == STAGES {
                    return Ok(Turn::failed("stage_failed"));
                }
                let Some(image) = bundles.image(target) else {
                    return Ok(Turn::failed("build_not_available"));
                };
                run.stages += 1;
                Ok(match unit.stage(target, &image) {
                    Ok(()) => Turn::Wait("uboot_written".to_owned()),
                    Err(StageFailure {
                        sent: false,
                        reason: Some(why),
                    }) if !retryable(&why) => Turn::Finish(Some(format!("device_refused:{why}"))),
                    Err(failure) => Turn::Wait(format!(
                        "uboot_not_written:{}",
                        failure.reason.as_deref().unwrap_or("unknown")
                    )),
                })
            }
            Next::Try(slot, bundle) => {
                if let Some(wait) = settle_os()? {
                    return Ok(Turn::Wait(wait));
                }
                let sent = Sent {
                    slot,
                    from: seen.boot_id,
                    id: bundle.manifest.loader(slot).id,
                };
                if !self.note_sent(job, Some(sent))? {
                    return Ok(Turn::Wait("stopping".to_owned()));
                }
                let answer = unit.try_loader(&seen.boot_id, slot, &bundle.signed);
                if matches!(answer, Err(LinkError::Refused(_))) && job.sent != Some(sent) {
                    self.note_sent(job, job.sent)?;
                }
                Ok(Turn::after(answer))
            }
            Next::Confirm => {
                if !unit.reach(&seen.boot_id) {
                    return Ok(Turn::Wait("commit_unreachable".to_owned()));
                }
                if !self.running() {
                    return Ok(Turn::Wait("stopping".to_owned()));
                }
                let confirmation = self.lock().control.confirm_loader(&seen);
                Ok(Turn::Wait(unit.confirm(&confirmation).err().map_or_else(
                    || "uboot_committed".to_owned(),
                    |e| describe(&e),
                )))
            }
        }
    }
}

#[cfg(test)]
#[path = "loaders_tests.rs"]
mod tests;
