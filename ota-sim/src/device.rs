use std::error::Error;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::time::Instant;

use bootctl::chosen::BootInfo;
use bootctl::confirm::{Confirmer, DeviceKey, SigningKey, VerifyingKey};
use bootctl::file::FileStore;
use bootctl::identity::{BootId, BuildIdentity, RunningSystem, hex, unhex};
use bootctl::record::{self, FLAG_FALLBACK_ALLOWED, Record};
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::store::RecordStore;
use bootctl::txn::{self, AutoRepair, ImageEvidence, LocalHealth, Proof, TxnError};
use bootctl::uboot::{self, Inputs, Key, RawRecord};
use bootctl::{Order, TrialRequest};
use otactl::approved::{Approved, Package, carried};
use otactl::files;
use otactl::measure::{CHUNK, fit_path, read_only, system_path};
use sha2::{Digest, Sha256};

use crate::conditions;
use crate::faults::{self, Stage};
use crate::supervision::{Handover, Supervision};
use crate::volumes::{Part, Update, Volumes};

pub type Failure = Box<dyn Error>;

type Authorize = fn(
    &Volumes,
    &mut FileStore,
    &DeviceKey,
    &RunningSystem,
    &Order,
    &VerifyingKey,
    &Path,
) -> io::Result<TrialRequest>;

#[derive(Debug)]
pub struct PowerLost;

impl fmt::Display for PowerLost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("power lost")
    }
}

impl Error for PowerLost {}

#[derive(Debug)]
pub struct Uncertain(String);

impl fmt::Display for Uncertain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for Uncertain {}

pub struct Bench {
    pub supervisor: PathBuf,
    pub boards: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behaviour {
    Good,
    Unhealthy,
    Crashing,
}

impl Behaviour {
    pub const ALL: [(Behaviour, &'static str); 3] = [
        (Behaviour::Good, "good"),
        (Behaviour::Unhealthy, "unhealthy"),
        (Behaviour::Crashing, "crashing"),
    ];

    pub fn from_name(name: &str) -> Option<Behaviour> {
        Behaviour::ALL
            .into_iter()
            .find(|(_, n)| *n == name)
            .map(|(b, _)| b)
    }

    pub fn name(self) -> &'static str {
        Behaviour::ALL
            .into_iter()
            .find(|(b, _)| *b == self)
            .map_or("", |(_, n)| n)
    }
}

pub trait Transfer {
    fn ready(&mut self) -> io::Result<()>;
    fn allowed(&mut self, part: Part, at: u64, most: usize) -> io::Result<usize>;
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize>;
    fn damage(&mut self, part: Part, at: u64, data: &mut [u8]);
    fn reached(&mut self, point: &str);
}

fn sha(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn receive(
    transfer: &mut dyn Transfer,
    mut update: Update,
    part: Part,
    bytes: u32,
    sha256: &[u8; 32],
) -> Result<(), Failure> {
    let name = part.name();
    let bytes = u64::from(bytes);
    let mut buffer = [0; CHUNK];
    let mut hash = Sha256::new();
    let mut at = 0;
    while at < bytes {
        let left = usize::try_from(bytes - at).map_or(CHUNK, |n| n.min(CHUNK));
        let most = transfer.allowed(part, at, left)?;
        let n = transfer
            .read(&mut buffer[..most])
            .map_err(|_| format!("{name}-interrupted"))?;
        if n == 0 {
            return Err(format!("{name}-too-short").into());
        }
        hash.update(&buffer[..n]);
        transfer.damage(part, at, &mut buffer[..n]);
        update
            .write(&buffer[..n])
            .map_err(|_| format!("{name}-not-written"))?;
        at += n as u64;
    }
    if hash.finalize()[..] != sha256[..] {
        return Err(format!("{name}-is-not-the-approved-one").into());
    }
    update
        .finish()
        .map_err(|_| format!("{name}-not-written").into())
}

pub struct Trust<'a> {
    pub controller: &'a VerifyingKey,
    pub approver: &'a VerifyingKey,
    pub approved: &'a [u8],
}

pub struct Device {
    dir: PathBuf,
    volumes: Volumes,
    store: FileStore,
    key: SigningKey,
    controller: VerifyingKey,
    approver: VerifyingKey,
    confirmer: Confirmer,
    bench: Bench,
    reg: u32,
    boots: u32,
    boot: BootInfo,
    build: BuildIdentity,
    settled: bool,
    repair_failed: bool,
    auto_repair: AutoRepair,
    commit_tried: bool,
    committed: bool,
    supervision: Option<Supervision>,
    time: (Instant, Instant),
}

fn public_key(dir: &Path, name: &str) -> Result<VerifyingKey, Failure> {
    let bytes = unhex(&fs::read_to_string(dir.join(name))?).ok_or("bad public key")?;
    Ok(VerifyingKey::from_bytes(&bytes).map_err(|_| "bad public key")?)
}

fn stored(dir: &Path) -> Result<Vec<u8>, Failure> {
    Ok(carried(&dir.join("approved"))?.ok_or("no approved builds")?)
}

fn approved(dir: &Path, approver: &VerifyingKey) -> Result<Approved, Failure> {
    Ok(Approved::open(approver, &stored(dir)?)
        .map_err(|e| format!("the stored approval is {e}"))?)
}

fn behaviour(dir: &Path, build: &BuildIdentity) -> Result<Behaviour, Failure> {
    let fit = hex(&build.fit_sha256);
    let text = fs::read_to_string(dir.join("behaviours"))?;
    Ok(text
        .lines()
        .find_map(|l| Behaviour::from_name(l.strip_prefix(&fit)?.strip_prefix(' ')?))
        .ok_or("no behaviour")?)
}

pub(crate) fn local_status(
    dir: &Path,
    build: &BuildIdentity,
    uptime: u64,
) -> Result<(bool, bool), Failure> {
    let conditions = conditions::load(dir)?;
    let good = behaviour(dir, build)? == Behaviour::Good;
    let agent = good && conditions.agent.is_some_and(|at| uptime >= u64::from(at));
    Ok((conditions.boot_completed, agent))
}

fn refused(e: &TxnError) -> String {
    plain(&format!("{e:?}"))
}

fn told(e: &TxnError) -> Failure {
    if e.outcome_uncertain() {
        Uncertain(refused(e)).into()
    } else {
        refused(e).into()
    }
}

fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn uuid(id: &BootId) -> String {
    let h = hex(id);
    [&h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]].join("-")
}

fn choose(
    dir: &Path,
    approver: &VerifyingKey,
    volumes: &Volumes,
    store: &mut FileStore,
    reg: u32,
) -> Result<(BootInfo, u32), Failure> {
    let approved = approved(dir, approver)?;
    store.reattach()?;
    let snap = faults::under(dir, Stage::Boot, store, Snapshot::load)?;
    if snap.power_lost() {
        return Err(PowerLost.into());
    }
    let newest = snap.newest();
    let decision = uboot::boot(
        &Inputs {
            el: 2,
            reg,
            key: Key::None,
            record_valid: newest.is_some(),
            record: newest.map_or_else(RawRecord::default, |r| RawRecord {
                seq: r.seq,
                active_slot: r.active.index(),
                flags: r.flags,
                max_fail: r.max_fail,
            }),
        },
        |s| {
            volumes
                .read_back(s)
                .is_ok_and(|p| approved.builds.holds(&p))
        },
    );
    let info = decision.boot_info().ok_or("U-Boot stopped")?;
    Ok((info, decision.reg))
}

impl Device {
    pub fn create(
        dir: &Path,
        trust: &Trust,
        behaviours: &str,
        builds: &Path,
        first: &Package,
    ) -> Result<VerifyingKey, Failure> {
        if trust.approver == trust.controller {
            return Err("the controller's key cannot approve builds".into());
        }
        if !Approved::open(trust.approver, trust.approved)?
            .builds
            .holds(first)
        {
            return Err("the first build is not approved".into());
        }
        fs::create_dir(dir)?;
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|_| "no randomness")?;
        files::create(&dir.join("device.key"), hex(&seed).as_bytes())?;
        for (name, key) in [
            ("controller.pub", trust.controller),
            ("approver.pub", trust.approver),
        ] {
            files::create(&dir.join(name), hex(&key.to_bytes()).as_bytes())?;
        }
        files::create(&dir.join("approved"), trust.approved)?;
        fs::write(dir.join("boots"), "0")?;
        fs::write(dir.join("behaviours"), behaviours)?;
        let volumes = Volumes::create(&dir.join("volumes"))?;
        for (part, path) in [
            (Part::System, system_path(builds, first)),
            (Part::Fit, fit_path(builds, first)),
        ] {
            let mut update = volumes.update(Slot::A, part)?;
            let mut file = read_only(&path)?;
            let mut buffer = [0; CHUNK];
            loop {
                match file.read(&mut buffer)? {
                    0 => break,
                    n => update.write(&buffer[..n])?,
                }
            }
            update.finish()?;
        }
        if volumes.read_back(Slot::A)? != *first {
            return Err("the first build is not the approved one".into());
        }
        let record = Record {
            seq: 1,
            active: Slot::A,
            flags: Slot::A.bootable_flag() | FLAG_FALLBACK_ALLOWED,
            max_fail: record::MAX_FAIL_DEFAULT,
            commit_time: 0,
            build_id: [first.identity.system.build_id(), [0; 8]],
        }
        .encode()
        .map_err(|e| format!("{e:?}"))?;
        conditions::create(dir)?;
        let mut store = FileStore::create(&dir.join("cache"))?;
        for lnum in 0..2 {
            store.change(lnum, &record).map_err(|e| format!("{e:?}"))?;
        }
        Ok(SigningKey::from_bytes(&seed).verifying_key())
    }

    pub fn power_on(dir: &Path, bench: Bench) -> Result<Device, Failure> {
        let mut store = FileStore::open(&dir.join("cache"))?;
        let key = SigningKey::from_bytes(
            &unhex(&fs::read_to_string(dir.join("device.key"))?).ok_or("bad device key")?,
        );
        let controller = public_key(dir, "controller.pub")?;
        let approver = public_key(dir, "approver.pub")?;
        let boots: u32 = fs::read_to_string(dir.join("boots"))?.parse()?;
        let volumes = Volumes::open(&dir.join("volumes"))?;
        let (boot, reg) = choose(dir, &approver, &volumes, &mut store, 0)?;
        let build = volumes.read_back(boot.slot)?.identity;
        let mut device = Device {
            dir: dir.to_owned(),
            volumes,
            store,
            confirmer: Confirmer::new(key.clone(), controller),
            key,
            controller,
            bench,
            approver,
            reg,
            boots,
            boot,
            build,
            settled: false,
            repair_failed: false,
            auto_repair: AutoRepair::default(),
            commit_tried: false,
            committed: false,
            supervision: None,
            time: (Instant::now(), Instant::now()),
        };
        device.clear_boards()?;
        device.booted(boot, reg)?;
        Ok(device)
    }

    fn booted(&mut self, boot: BootInfo, reg: u32) -> Result<(), Failure> {
        self.boot = boot;
        self.build = self.volumes.read_back(boot.slot)?.identity;
        self.reg = reg;
        self.boots += 1;
        fs::write(self.dir.join("boots"), self.boots.to_string())?;
        self.confirmer = Confirmer::new(self.key.clone(), self.controller);
        self.settled = false;
        self.repair_failed = false;
        self.auto_repair = AutoRepair::default();
        self.commit_tried = false;
        self.committed = false;
        if boot.trial && behaviour(&self.dir, &self.build)? == Behaviour::Crashing {
            return self.restart();
        }
        self.settle()?;
        if boot.trial && !self.committed {
            self.supervise()?;
        }
        Ok(())
    }

    fn board_prefix(&self) -> String {
        format!(
            "board-{}-",
            &hex(&self.key.verifying_key().to_bytes())[..16]
        )
    }

    fn clear_boards(&self) -> Result<(), Failure> {
        let prefix = self.board_prefix();
        for entry in fs::read_dir(&self.bench.boards)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    fn supervise(&mut self) -> Result<(), Failure> {
        let name = format!("{}{}", self.board_prefix(), self.boots);
        self.supervision = Some(Supervision::start(
            &self.bench.supervisor,
            &self.bench.boards.join(name),
            &Handover {
                chosen: &self.chosen(),
                boot_id: &uuid(&self.boot_id()),
            },
            &conditions::load(&self.dir)?,
        )?);
        Ok(())
    }

    fn on_record<T>(
        &mut self,
        stage: Stage,
        work: impl FnOnce(&mut FileStore, &BootInfo) -> Result<T, TxnError>,
    ) -> Result<Result<T, TxnError>, Failure> {
        let boot = &self.boot;
        let result = faults::under(&self.dir, stage, &mut self.store, |store| work(store, boot))?;
        if !self.store.powered() {
            return Err(PowerLost.into());
        }
        if result.as_ref().is_err_and(TxnError::outcome_uncertain) {
            self.settled = false;
        }
        Ok(result)
    }

    fn now(&self) -> Instant {
        let (simulated, real) = self.time;
        self.supervision
            .as_ref()
            .map_or_else(|| simulated + real.elapsed(), |s| s.moment().monotonic)
    }

    fn release(&mut self) -> Result<(), Failure> {
        self.time = (self.now(), Instant::now());
        if let Some(supervision) = self.supervision.take() {
            let committed = if self.committed { "yes" } else { "no" };
            writeln!(
                fs::File::options()
                    .create(true)
                    .append(true)
                    .open(self.dir.join("trials"))?,
                "boot {} {} committed {committed}",
                self.boots,
                supervision.summary()?
            )?;
        }
        Ok(())
    }

    fn settle(&mut self) -> Result<(), Failure> {
        self.repair()?;
        if self.committed {
            self.settle_trial()?;
        }
        Ok(())
    }

    fn settle_trial(&mut self) -> Result<(), Failure> {
        let running = self.running()?;
        let home = self.dir.clone();
        let Some(mut supervision) = self.supervision.take() else {
            return Ok(());
        };
        let result = self.on_record(Stage::Settle, |store, _| {
            txn::settle_trial(store, &running, &mut supervision.link(&home))
        })?;
        self.supervision = Some(supervision);
        if result.is_ok_and(|done| done.settled.is_ok()) {
            self.release()?;
        }
        Ok(())
    }

    fn repair(&mut self) -> Result<(), Failure> {
        if self.settled || self.repair_failed {
            return Ok(());
        }
        let running = (self.boot.reason == bootctl::BootReason::Trial)
            .then(|| self.running())
            .transpose()?;
        let now = self.now();
        let mut auto_repair = std::mem::take(&mut self.auto_repair);
        let result = self.on_record(Stage::Repair, |store, boot| match &running {
            Some(system) => txn::repair_trial(store, system),
            None => auto_repair.repair(store, boot, now),
        })?;
        self.auto_repair = auto_repair;
        match result {
            Ok(_) => {
                let snap = Snapshot::load(&mut self.store);
                self.settled = snap.fully_readable();
                self.committed =
                    snap.consistent() && snap.newest().is_some_and(|r| r.active == self.boot.slot);
            }
            Err(e) => self.repair_failed = e.outcome_uncertain(),
        }
        Ok(())
    }

    fn restart(&mut self) -> Result<(), Failure> {
        self.release()?;
        let (boot, reg) = choose(
            &self.dir,
            &self.approver,
            &self.volumes,
            &mut self.store,
            self.reg,
        )?;
        self.booted(boot, reg)
    }

    fn set_state(&mut self, state: u8) {
        self.reg = uboot::reg_compose(self.reg, state, uboot::reg_fail_count(self.reg));
    }

    pub fn boot_id(&self) -> BootId {
        let digest = sha(format!(
            "{} {}",
            hex(&self.key.verifying_key().to_bytes()),
            self.boots
        )
        .as_bytes());
        let mut id = [0; 16];
        id.copy_from_slice(&digest[..16]);
        id
    }

    fn chosen(&self) -> [(&'static str, Vec<u8>); 6] {
        let boot = &self.boot;
        [
            ("opendot,slot", format!("{}\0", boot.slot).into_bytes()),
            (
                "opendot,boot-reason",
                format!("{}\0", boot.reason.name()).into_bytes(),
            ),
            (
                "opendot,trial",
                u32::from(boot.trial).to_be_bytes().to_vec(),
            ),
            ("opendot,fail-count", boot.fail_count.to_be_bytes().to_vec()),
            ("opendot,record-seq", boot.record_seq.to_be_bytes().to_vec()),
            ("opendot,fit-sha256", self.build.fit_sha256.to_vec()),
        ]
    }

    pub fn running(&self) -> Result<RunningSystem, Failure> {
        let build = self.build;
        let id = uuid(&self.boot_id());
        let boot = &self.boot;
        let chosen = self.chosen();
        let stage1 = format!(
            "format 1\nboot-id {id}\nslot {}\nslot-policy uboot\nbytes {}\nsha256 {}\n",
            boot.slot,
            build.system.bytes,
            hex(&build.system.sha256)
        );
        Ok(RunningSystem::from_parts(
            |name| {
                chosen
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| v.as_slice())
            },
            &format!("{id}\n"),
            &stage1,
        )?)
    }

    pub fn tick(&mut self) -> Result<(), Failure> {
        let Some(supervision) = &mut self.supervision else {
            return Ok(());
        };
        let conditions = conditions::load(&self.dir)?;
        supervision.advance(&conditions)?;
        if supervision.ended()? {
            return self.restart();
        }
        if self.committed {
            self.settle()?;
        }
        Ok(())
    }

    pub fn statement(&mut self, nonce: [u8; 32]) -> Result<Vec<u8>, Failure> {
        self.settle()?;
        let running = self.running()?;
        let snap = self
            .on_record(Stage::Statement, |store, _| Ok(Snapshot::load(store)))?
            .map_err(|e| refused(&e))?;
        Ok(self
            .confirmer
            .statement(&running, &snap, nonce, self.now())
            .map_err(|e| format!("{e:?}"))?
            .to_vec())
    }

    pub fn confirm(&mut self, confirmation: &[u8]) -> Result<(), Failure> {
        self.settle()?;
        let now = self.now();
        let remote = self
            .confirmer
            .accept(confirmation, now)
            .map_err(|e| format!("{e:?}"))?;
        if self.commit_tried {
            return Err("commit-already-tried".into());
        }
        let running = self.running()?;
        let home = self.dir.clone();
        let supervision = self.supervision.as_ref().ok_or("no-supervisor")?;
        let uptime = supervision.moment().uptime.as_secs();
        let (boot_completed, agent) = local_status(&home, running.build(), uptime)?;
        let proof = Proof {
            health: LocalHealth {
                supervisor: supervision.read().map_err(|e| plain(&format!("{e:?}")))?,
                boot_completed,
                agent,
            },
            remote,
        };
        let mut supervision = self.supervision.take().ok_or("no-supervisor")?;
        let result = self.on_record(Stage::Commit, |store, _| {
            txn::commit_trial(store, &running, &proof, &mut supervision.link(&home), 0)
        })?;
        self.supervision = Some(supervision);
        self.commit_tried = !matches!(result, Err(TxnError::Refused(_)));
        let done = result.map_err(|e| told(&e))?;
        self.committed = true;
        if done.settled.is_ok() {
            self.release()?;
        }
        Ok(())
    }

    fn same_boot(&self, from: &BootId) -> Result<(), Failure> {
        if *from == self.boot_id() {
            Ok(())
        } else {
            Err("another-boot".into())
        }
    }

    fn approved(&self) -> Result<Approved, Failure> {
        approved(&self.dir, &self.approver)
    }

    pub fn approve(&mut self, list: &[u8], transfer: &mut dyn Transfer) -> Result<u64, Failure> {
        let path = self.dir.join("approved");
        let offered = Approved::open(&self.approver, list).map_err(|e| format!("approval-{e}"))?;
        let held = self.approved()?;
        let not_stored = |_| "approval-not-stored";
        if offered.sequence < held.sequence {
            return Err("approval-older".into());
        }
        if offered.sequence == held.sequence {
            if stored(&self.dir)? != list {
                return Err("approval-conflicts".into());
            }
            files::sync_parent(&path).map_err(not_stored)?;
            return Ok(held.sequence);
        }
        let running = offered.builds.by_fit(&self.build.fit_sha256);
        if running.is_none_or(|p| p.identity != self.build) {
            return Err("approval-drops-the-running-build".into());
        }
        let other = self.boot.slot.other();
        let snapshot = Snapshot::load(&mut self.store);
        let removes_build = held
            .builds
            .iter()
            .any(|b| !offered.builds.holds(&b.package));
        if removes_build {
            if !snapshot.consistent() {
                return Err("approval-retained-unknown".into());
            }
            if snapshot.newest().is_none_or(|r| r.is_bootable(other)) {
                let pair = self
                    .volumes
                    .read_back(other)
                    .map_err(|_| "approval-retained-unknown")?;
                if !held.builds.holds(&pair) {
                    return Err("approval-retained-unknown".into());
                }
                if !offered.builds.holds(&pair) {
                    return Err("approval-drops-the-retained-build".into());
                }
            }
        }
        transfer.reached("approval-checked");
        let new = files::stage(&path, list).map_err(not_stored)?;
        transfer.reached("approval-written");
        files::publish(&new, &path).map_err(not_stored)?;
        transfer.reached("approval-stored");
        Ok(offered.sequence)
    }

    fn leased_update(
        &mut self,
        lease: &txn::InactiveSlotLease,
        stage: Stage,
        part: Part,
    ) -> Result<Update, Failure> {
        let target = self
            .on_record(stage, |store, boot| lease.recheck(store, boot))?
            .map_err(|e| told(&e))?;
        Ok(self.volumes.update(target, part)?)
    }

    pub fn install(
        &mut self,
        from: &BootId,
        slot: Slot,
        package: &Package,
        transfer: &mut dyn Transfer,
    ) -> Result<u32, Failure> {
        self.same_boot(from)?;
        let approved = self.approved()?;
        if !approved.builds.holds(package) {
            return Err("not-approved".into());
        }
        let running = self.running()?;
        let active = self
            .volumes
            .read_back(self.boot.slot)
            .map_err(|_| "running-pair-unverified")?;
        if active.identity != self.build || !approved.builds.holds(&active) {
            return Err("running-pair-unverified".into());
        }
        self.settle()?;
        let lease = self
            .on_record(Stage::Begin, |store, _| {
                txn::begin_verified_update(store, &running, slot, &active.identity)
            })?
            .map_err(|e| told(&e))?;
        transfer.ready()?;
        self.leased_update(&lease, Stage::ClearFit, Part::Fit)?
            .finish()?;
        let system = self.leased_update(&lease, Stage::WriteSystem, Part::System)?;
        let identity = &package.identity;
        receive(
            transfer,
            system,
            Part::System,
            identity.system.bytes,
            &identity.system.sha256,
        )?;
        let fit = self.leased_update(&lease, Stage::WriteFit, Part::Fit)?;
        receive(
            transfer,
            fit,
            Part::Fit,
            package.fit_bytes,
            &identity.fit_sha256,
        )?;
        match transfer.read(&mut [0]) {
            Ok(0) => {}
            Ok(_) => return Err("too-long".into()),
            Err(_) => return Err("not-closed".into()),
        }
        transfer.reached("readback");
        let readback = self.volumes.read_back(slot)?;
        if readback.fit_bytes != package.fit_bytes {
            return Err("the-slot-holds-another-length".into());
        }
        let approved = self.approved()?;
        let bound = approved
            .builds
            .by_fit(&readback.identity.fit_sha256)
            .ok_or("the-slot-holds-an-unapproved-FIT")?;
        let evidence = ImageEvidence {
            manifest: *identity,
            readback: readback.identity,
            fit_system: bound.identity.system,
        };
        let record = self
            .on_record(Stage::Mark, |store, boot| {
                txn::mark_installed(store, boot, lease, &evidence)
            })?
            .map_err(|e| told(&e))?;
        Ok(record.seq)
    }

    pub fn retained(
        &mut self,
        from: &BootId,
        slot: Slot,
        build: &BuildIdentity,
    ) -> Result<u32, Failure> {
        self.same_boot(from)?;
        self.settle()?;
        let held = self.volumes.read_back(slot)?;
        if held.identity != *build || !self.approved()?.builds.holds(&held) {
            return Err("the-slot-holds-another-build".into());
        }
        Ok(
            txn::authorize_trial(&mut self.store, &self.boot, slot, build)
                .map_err(|e| refused(&e))?
                .seq(),
        )
    }

    pub fn try_retained(
        &mut self,
        from: &BootId,
        slot: Slot,
        seq: u32,
        build: &BuildIdentity,
    ) -> Result<(), Failure> {
        let order = self.order(from, slot, seq, build);
        self.start_trial(&order, Volumes::authorize_rollback)
    }

    pub fn try_slot(
        &mut self,
        from: &BootId,
        slot: Slot,
        seq: u32,
        build: &BuildIdentity,
    ) -> Result<(), Failure> {
        self.try_order(&self.order(from, slot, seq, build))
    }

    pub fn try_order(&mut self, order: &Order) -> Result<(), Failure> {
        self.start_trial(order, Volumes::authorize_trial)
    }

    fn order(&self, from: &BootId, slot: Slot, seq: u32, build: &BuildIdentity) -> Order {
        Order {
            device: self.key.verifying_key().to_bytes(),
            from_boot: *from,
            slot,
            seq,
            build: *build,
        }
    }

    fn start_trial(&mut self, order: &Order, authorize: Authorize) -> Result<(), Failure> {
        self.same_boot(&order.from_boot)?;
        let device = self.key.verifying_key().to_bytes();
        if order.device != device {
            return Err("another-device".into());
        }
        self.settle()?;
        let running = self.running()?;
        let request = authorize(
            &self.volumes,
            &mut self.store,
            &device,
            &running,
            order,
            &self.approver,
            &self.dir.join("approved"),
        )?;
        self.set_state(uboot::state(request.slot(), uboot::Kind::TrialRequest));
        self.restart()
            .map_err(|e| Uncertain(plain(&e.to_string())).into())
    }

    pub fn reboot(&mut self, from: &BootId) -> Result<(), Failure> {
        self.same_boot(from)?;
        self.set_state(uboot::STATE_ORDERLY);
        self.restart()
    }
}
