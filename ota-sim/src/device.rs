use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bootctl::chosen::BootInfo;
use bootctl::confirm::{Confirmer, SigningKey, VerifyingKey};
use bootctl::file::FileStore;
use bootctl::identity::{BootId, BuildIdentity, RunningSystem, SystemId, hex, unhex};
use bootctl::record::{self, FLAG_FALLBACK_ALLOWED, Record};
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::store::RecordStore;
use bootctl::txn::{self, ImageEvidence, LocalHealth, Proof, TxnError};
use bootctl::uboot::{self, Inputs, Key, RawRecord};
use sha2::{Digest, Sha256};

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

#[derive(Clone, Debug)]
pub struct Image {
    pub fit: Vec<u8>,
    pub system: Vec<u8>,
}

fn sha(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

impl Image {
    pub fn make(version: &str, behaviour: Behaviour) -> Image {
        let mut system = format!("simulated system {version}\n").into_bytes();
        system.resize(8192, 0);
        let fit = format!(
            "simulated fit {version}\nbytes {}\nsha256 {}\nbehaviour {}\n",
            system.len(),
            hex(&sha(&system)),
            behaviour.name()
        );
        Image {
            fit: fit.into_bytes(),
            system,
        }
    }

    pub fn identity(&self) -> BuildIdentity {
        BuildIdentity {
            fit_sha256: sha(&self.fit),
            system: SystemId {
                bytes: self.system.len() as u32,
                sha256: sha(&self.system),
            },
        }
    }

    fn field(&self, name: &str) -> Option<&str> {
        str::from_utf8(&self.fit)
            .ok()?
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
    }

    fn fit_system(&self) -> Option<SystemId> {
        Some(SystemId {
            bytes: self.field("bytes")?.parse().ok()?,
            sha256: unhex(self.field("sha256")?)?,
        })
    }

    fn behaviour(&self) -> Option<Behaviour> {
        Behaviour::from_name(self.field("behaviour")?)
    }

    fn loads(&self) -> bool {
        self.behaviour().is_some() && self.fit_system() == Some(self.identity().system)
    }

    pub fn read(dir: &Path) -> Option<Image> {
        Some(Image {
            fit: fs::read(dir.join("fit")).ok()?,
            system: fs::read(dir.join("system")).ok()?,
        })
    }

    pub fn write(&self, dir: &Path) -> Result<(), Failure> {
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        fs::create_dir(dir)?;
        fs::write(dir.join("system"), &self.system)?;
        fs::write(dir.join("fit"), &self.fit)?;
        Ok(())
    }
}

pub struct Device {
    dir: PathBuf,
    images: PathBuf,
    store: FileStore,
    key: SigningKey,
    controller: VerifyingKey,
    confirmer: Confirmer,
    trial_limit: Duration,
    reg: u32,
    boots: u32,
    boot: BootInfo,
    booted: Instant,
}

fn slot_dir(dir: &Path, slot: Slot) -> PathBuf {
    dir.join(format!("slot-{slot}"))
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

fn choose(dir: &Path, store: &mut FileStore, reg: u32) -> Result<(BootInfo, u32), Failure> {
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
        |s| Image::read(&slot_dir(dir, s)).is_some_and(|i| i.loads()),
    );
    let info = decision.boot_info().ok_or("U-Boot stopped")?;
    Ok((info, decision.reg))
}

impl Device {
    pub fn create(
        dir: &Path,
        controller: &VerifyingKey,
        first: &Image,
    ) -> Result<VerifyingKey, Failure> {
        fs::create_dir(dir)?;
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|_| "no randomness")?;
        otactl::files::create(&dir.join("device.key"), hex(&seed).as_bytes())?;
        fs::write(dir.join("controller.pub"), hex(&controller.to_bytes()))?;
        fs::write(dir.join("boots"), "0")?;
        first.write(&slot_dir(dir, Slot::A))?;
        let record = Record {
            seq: 1,
            active: Slot::A,
            flags: Slot::A.bootable_flag() | FLAG_FALLBACK_ALLOWED,
            max_fail: record::MAX_FAIL_DEFAULT,
            commit_time: 0,
            build_id: [first.identity().system.build_id(), [0; 8]],
        }
        .encode()
        .map_err(|e| format!("{e:?}"))?;
        let mut store = FileStore::create(&dir.join("cache"))?;
        for lnum in 0..2 {
            store.change(lnum, &record).map_err(|e| format!("{e:?}"))?;
        }
        Ok(SigningKey::from_bytes(&seed).verifying_key())
    }

    pub fn power_on(dir: &Path, images: &Path, trial_limit: Duration) -> Result<Device, Failure> {
        let mut store = FileStore::open(&dir.join("cache"))?;
        let key = SigningKey::from_bytes(
            &unhex(&fs::read_to_string(dir.join("device.key"))?).ok_or("bad device key")?,
        );
        let controller = VerifyingKey::from_bytes(
            &unhex(&fs::read_to_string(dir.join("controller.pub"))?).ok_or("bad controller key")?,
        )
        .map_err(|_| "bad controller key")?;
        let boots: u32 = fs::read_to_string(dir.join("boots"))?.parse()?;
        let (boot, reg) = choose(dir, &mut store, 0)?;
        let mut device = Device {
            dir: dir.to_owned(),
            images: images.to_owned(),
            store,
            confirmer: Confirmer::new(key.clone(), controller),
            key,
            controller,
            trial_limit,
            reg,
            boots,
            boot,
            booted: Instant::now(),
        };
        device.booted(boot, reg)?;
        Ok(device)
    }

    fn booted(&mut self, boot: BootInfo, reg: u32) -> Result<(), Failure> {
        self.boot = boot;
        self.reg = reg;
        self.boots += 1;
        fs::write(self.dir.join("boots"), self.boots.to_string())?;
        self.confirmer = Confirmer::new(self.key.clone(), self.controller);
        self.booted = Instant::now();
        if boot.trial && self.behaviour()? == Behaviour::Crashing {
            self.restart()?;
        }
        Ok(())
    }

    fn restart(&mut self) -> Result<(), Failure> {
        let (boot, reg) = choose(&self.dir, &mut self.store, self.reg)?;
        self.booted(boot, reg)
    }

    fn set_state(&mut self, state: u8) {
        self.reg = uboot::reg_compose(self.reg, state, uboot::reg_fail_count(self.reg));
    }

    fn image(&self) -> Result<Image, Failure> {
        Ok(Image::read(&slot_dir(&self.dir, self.boot.slot)).ok_or("the running slot is empty")?)
    }

    fn behaviour(&self) -> Result<Behaviour, Failure> {
        Ok(self.image()?.behaviour().ok_or("no behaviour")?)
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
        let build = self.image()?.identity();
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
                agent: self.behaviour()? == Behaviour::Good,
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

    pub fn install(
        &mut self,
        from: &BootId,
        slot: Slot,
        build: &BuildIdentity,
    ) -> Result<u32, Failure> {
        self.same_boot(from)?;
        let image = Image::read(&self.images.join(hex(&build.fit_sha256)))
            .ok_or("the prepared image is missing")?;
        let lease =
            txn::begin_update(&mut self.store, &self.boot, slot).map_err(|e| refused(&e))?;
        let target = slot_dir(&self.dir, slot);
        image.write(&target)?;
        let written = Image::read(&target).ok_or("the written slot is unreadable")?;
        let evidence = ImageEvidence {
            manifest: *build,
            readback: written.identity(),
            fit_system: written.fit_system().ok_or("no system in the FIT")?,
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
        let held = Image::read(&slot_dir(&self.dir, slot)).ok_or("the slot is empty")?;
        if held.identity() != *build {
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
