use std::error::Error;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bootctl::chosen::BootInfo;
use bootctl::confirm::{Confirmer, SigningKey, VerifyingKey};
use bootctl::file::FileStore;
use bootctl::identity::{BootId, BuildIdentity, RunningSystem, hex, unhex};
use bootctl::record::{self, FLAG_FALLBACK_ALLOWED, Record};
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::store::RecordStore;
use bootctl::txn::{self, ImageEvidence, LocalHealth, Proof, TxnError};
use bootctl::uboot::{self, Inputs, Key, RawRecord};
use otactl::approved::{Approved, Package, carried};
use otactl::files;
use otactl::measure::{CHUNK, fit_path, read_only, system_path};
use sha2::{Digest, Sha256};

use crate::volumes::{Part, Update, Volumes};

pub type Failure = Box<dyn Error>;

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
    trial_limit: Duration,
    reg: u32,
    boots: u32,
    boot: BootInfo,
    build: BuildIdentity,
    booted: Instant,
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

fn refused(e: &TxnError) -> String {
    format!("{e:?}")
        .chars()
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
    let snap = Snapshot::load(store);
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
        let mut store = FileStore::create(&dir.join("cache"))?;
        for lnum in 0..2 {
            store.change(lnum, &record).map_err(|e| format!("{e:?}"))?;
        }
        Ok(SigningKey::from_bytes(&seed).verifying_key())
    }

    pub fn power_on(dir: &Path, trial_limit: Duration) -> Result<Device, Failure> {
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
            approver,
            trial_limit,
            reg,
            boots,
            boot,
            build,
            booted: Instant::now(),
        };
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
        self.booted = Instant::now();
        if boot.trial && behaviour(&self.dir, &self.build)? == Behaviour::Crashing {
            self.restart()?;
        }
        Ok(())
    }

    fn restart(&mut self) -> Result<(), Failure> {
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

    pub fn running(&self) -> Result<RunningSystem, Failure> {
        let build = self.build;
        let id = uuid(&self.boot_id());
        let boot = &self.boot;
        let chosen = [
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
            ("opendot,fit-sha256", build.fit_sha256.to_vec()),
        ];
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
        let committed = Snapshot::load(&mut self.store)
            .newest()
            .is_some_and(|r| r.active == self.boot.slot);
        if self.boot.trial && !committed && self.booted.elapsed() >= self.trial_limit {
            self.restart()?;
        }
        Ok(())
    }

    pub fn statement(&mut self, nonce: [u8; 32]) -> Result<Vec<u8>, Failure> {
        let running = self.running()?;
        let snap = Snapshot::load(&mut self.store);
        Ok(self
            .confirmer
            .statement(&running, &snap, nonce, Instant::now())
            .map_err(|e| format!("{e:?}"))?
            .to_vec())
    }

    pub fn confirm(&mut self, confirmation: &[u8]) -> Result<(), Failure> {
        let remote = self
            .confirmer
            .accept(confirmation, Instant::now())
            .map_err(|e| format!("{e:?}"))?;
        let proof = Proof {
            health: LocalHealth {
                boot_id: self.boot_id(),
                boot_completed: true,
                network: true,
                sshd: true,
                agent: behaviour(&self.dir, &self.build)? == Behaviour::Good,
            },
            remote,
        };
        let running = self.running()?;
        txn::commit_trial(&mut self.store, &running, &proof, Instant::now(), 0)
            .map_err(|e| refused(&e))?;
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
        let bootable = Snapshot::load(&mut self.store)
            .newest()
            .is_none_or(|r| r.is_bootable(other));
        if bootable
            && let Ok(pair) = self.volumes.read_back(other)
            && held.builds.holds(&pair)
            && !offered.builds.holds(&pair)
        {
            return Err("approval-drops-the-retained-build".into());
        }
        transfer.reached("approval-checked");
        let new = files::stage(&path, list).map_err(not_stored)?;
        transfer.reached("approval-written");
        files::publish(&new, &path).map_err(not_stored)?;
        transfer.reached("approval-stored");
        Ok(offered.sequence)
    }

    pub fn install(
        &mut self,
        from: &BootId,
        slot: Slot,
        package: &Package,
        transfer: &mut dyn Transfer,
    ) -> Result<u32, Failure> {
        self.same_boot(from)?;
        if !self.approved()?.builds.holds(package) {
            return Err("not-approved".into());
        }
        let lease =
            txn::begin_update(&mut self.store, &self.boot, slot).map_err(|e| refused(&e))?;
        transfer.ready()?;
        self.volumes.update(slot, Part::Fit)?.finish()?;
        let system = self.volumes.update(slot, Part::System)?;
        let identity = &package.identity;
        receive(
            transfer,
            system,
            Part::System,
            identity.system.bytes,
            &identity.system.sha256,
        )?;
        let fit = self.volumes.update(slot, Part::Fit)?;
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
        let record = txn::mark_installed(&mut self.store, &self.boot, lease, &evidence)
            .map_err(|e| refused(&e))?;
        Ok(record.seq)
    }

    pub fn retained(
        &mut self,
        from: &BootId,
        slot: Slot,
        build: &BuildIdentity,
    ) -> Result<u32, Failure> {
        self.same_boot(from)?;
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

    pub fn try_slot(
        &mut self,
        from: &BootId,
        slot: Slot,
        seq: u32,
        build: &BuildIdentity,
    ) -> Result<(), Failure> {
        self.same_boot(from)?;
        let request = txn::authorize_trial(&mut self.store, &self.boot, slot, build)
            .map_err(|e| refused(&e))?;
        if request.seq() != seq {
            return Err("another-seq".into());
        }
        self.set_state(uboot::state(request.slot(), uboot::Kind::TrialRequest));
        self.restart()
    }

    pub fn reboot(&mut self, from: &BootId) -> Result<(), Failure> {
        self.same_boot(from)?;
        self.set_state(uboot::STATE_ORDERLY);
        self.restart()
    }
}
