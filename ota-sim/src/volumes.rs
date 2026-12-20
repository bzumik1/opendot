use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use bootctl::confirm::{DeviceKey, VerifyingKey};
use bootctl::file::{FileStore, VOLUME_LEB_BYTES};
use bootctl::identity::{BuildIdentity, SystemId};
use bootctl::slot::Slot;
use bootctl::{Order, RunningSystem, Snapshot, TrialRequest, txn};
use otactl::approved::{Approved, MAX_FIT_BYTES, MAX_SYSTEM_BYTES, Package, carried};
use otactl::measure::{digest, open_regular, read_only};

const DEVICE_TREES: [&str; 3] = ["/dev", "/sys", "/proc"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    System,
    Fit,
}

impl Part {
    pub const ALL: [Part; 2] = [Part::System, Part::Fit];

    pub fn name(self) -> &'static str {
        match self {
            Part::System => "system",
            Part::Fit => "fit",
        }
    }

    fn lebs(self) -> u64 {
        match self {
            Part::System => 508,
            Part::Fit => 53,
        }
    }

    fn limit(self) -> u64 {
        match self {
            Part::System => MAX_SYSTEM_BYTES.into(),
            Part::Fit => MAX_FIT_BYTES.into(),
        }
    }

    pub fn volume(self, slot: Slot) -> &'static str {
        match (self, slot) {
            (Part::Fit, Slot::A) => "7-boot_a",
            (Part::Fit, Slot::B) => "8-boot_b",
            (Part::System, Slot::A) => "9-system_a",
            (Part::System, Slot::B) => "10-system_b",
        }
    }
}

#[derive(Debug)]
pub struct Volumes {
    dir: PathBuf,
}

#[derive(Debug)]
pub struct Update {
    file: File,
    at: u64,
    limit: u64,
}

fn with_record(
    store: &mut FileStore,
    device: &DeviceKey,
    running: &RunningSystem,
    order: &Order,
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<TrialRequest> {
    if device != &order.device || running.boot_id() != &order.from_boot {
        return Err(io::Error::other("another-device-or-boot"));
    }
    let boot = running.boot();
    let before = Snapshot::load(store);
    let rec = before
        .newest()
        .ok_or_else(|| io::Error::other("no-record"))?;
    if !before.consistent()
        || rec.validate().is_err()
        || rec.build_id[usize::from(boot.slot.index())] != running.build().system.build_id()
    {
        return Err(io::Error::other("trial-record-mismatch"));
    }
    let request = txn::authorize_trial(store, boot, order.slot, &order.build)
        .map_err(|_| io::Error::other("trial-record-refused"))?;
    if request.seq() != order.seq || rec.seq != order.seq {
        return Err(io::Error::other("another-seq"));
    }
    verify()?;
    if Snapshot::load(store) != before {
        return Err(io::Error::other("trial-state-changed"));
    }
    Ok(request)
}

fn with_approvals(
    approver: &VerifyingKey,
    list: &Path,
    verify: impl FnOnce(&Approved) -> io::Result<()>,
) -> io::Result<()> {
    let bytes = carried(list)?.ok_or_else(|| io::Error::other("missing-approval"))?;
    let approved = Approved::open(approver, &bytes).map_err(io::Error::other)?;
    verify(&approved)?;
    if carried(list)? != Some(bytes) {
        return Err(io::Error::other("trial-state-changed"));
    }
    Ok(())
}

impl Volumes {
    pub fn authorize_trial(
        &self,
        store: &mut FileStore,
        device: &DeviceKey,
        running: &RunningSystem,
        order: &Order,
        approver: &VerifyingKey,
        list: &Path,
    ) -> io::Result<TrialRequest> {
        with_record(store, device, running, order, || {
            with_approvals(approver, list, |approved| {
                for (slot, build) in [
                    (running.boot().slot, running.build()),
                    (order.slot, &order.build),
                ] {
                    if !self.holds(approved, slot, build)? {
                        return Err(io::Error::other("trial-pair-unverified"));
                    }
                }
                Ok(())
            })
        })
    }

    pub fn authorize_rollback(
        &self,
        store: &mut FileStore,
        device: &DeviceKey,
        running: &RunningSystem,
        order: &Order,
        approver: &VerifyingKey,
        list: &Path,
    ) -> io::Result<TrialRequest> {
        with_record(store, device, running, order, || {
            with_approvals(approver, list, |approved| {
                if !self.holds(approved, order.slot, &order.build)? {
                    return Err(io::Error::other("the-slot-holds-another-build"));
                }
                Ok(())
            })
        })
    }

    fn holds(&self, approved: &Approved, slot: Slot, build: &BuildIdentity) -> io::Result<bool> {
        let held = self.read_back(slot)?;
        Ok(held.identity == *build && approved.builds.holds(&held))
    }

    pub fn create(dir: &Path) -> io::Result<Volumes> {
        fs::create_dir(dir)?;
        let volumes = Volumes::open(dir)?;
        for slot in [Slot::A, Slot::B] {
            for part in Part::ALL {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(volumes.path(slot, part))?;
            }
        }
        Ok(volumes)
    }

    pub fn open(dir: &Path) -> io::Result<Volumes> {
        if !fs::symlink_metadata(dir)?.is_dir() {
            return Err(io::Error::other("the volumes are not a directory"));
        }
        let dir = fs::canonicalize(dir)?;
        if DEVICE_TREES.iter().any(|t| dir.starts_with(t)) {
            return Err(io::Error::other("the volumes are in a device tree"));
        }
        Ok(Volumes { dir })
    }

    fn path(&self, slot: Slot, part: Part) -> PathBuf {
        self.dir.join(part.volume(slot))
    }

    pub fn update(&self, slot: Slot, part: Part) -> io::Result<Update> {
        let file = open_regular(&self.path(slot, part), OpenOptions::new().write(true))?;
        file.set_len(0)?;
        file.sync_all()?;
        Ok(Update {
            file,
            at: 0,
            limit: part.limit().min(part.lebs() * VOLUME_LEB_BYTES as u64),
        })
    }

    pub fn read_back(&self, slot: Slot) -> io::Result<Package> {
        let read = |part: Part| {
            let mut file = read_only(&self.path(slot, part))?;
            let (bytes, sha256) = digest(&mut file, part.limit())?;
            let bytes = u32::try_from(bytes).map_err(io::Error::other)?;
            Ok::<_, io::Error>((bytes, sha256))
        };
        let (bytes, sha256) = read(Part::System)?;
        let (fit_bytes, fit_sha256) = read(Part::Fit)?;
        Ok(Package {
            fit_bytes,
            identity: BuildIdentity {
                fit_sha256,
                system: SystemId { bytes, sha256 },
            },
        })
    }
}

impl Update {
    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if self.at + data.len() as u64 > self.limit {
            return Err(io::Error::other("the volume is full"));
        }
        self.file.write_all(data)?;
        self.at += data.len() as u64;
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        self.file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bootctl::confirm::SigningKey;
    use bootctl::identity::hex;
    use otactl::approved::Builds;

    fn builds() -> Builds {
        let mut builds = Builds::default();
        let sha = hex(&[2; 32]);
        builds.add(&["v1", "4096", &sha, "4096", &sha]).unwrap();
        builds
    }

    #[test]
    fn the_model_has_the_measured_geometry() {
        let bytes = |p: Part| p.lebs() * VOLUME_LEB_BYTES as u64;
        assert_eq!(VOLUME_LEB_BYTES, 258_048);
        assert_eq!(bytes(Part::System), 131_088_384);
        assert_eq!(bytes(Part::System), u64::from(MAX_SYSTEM_BYTES));
        assert_eq!(bytes(Part::Fit), 13_676_544);
        assert!(bytes(Part::Fit) >= u64::from(MAX_FIT_BYTES));
    }

    #[test]
    fn approvals_replaced_during_verification_are_refused() {
        let dir = std::env::temp_dir().join(format!("approvals-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let list = dir.join("approved");
        let key = SigningKey::from_bytes(&[3; 32]);
        let signed = |sequence| crate::lab::sign(&key, sequence, &builds());
        fs::write(&list, signed(1)).unwrap();
        let attempt = |replacement: Option<Vec<u8>>| {
            with_approvals(&key.verifying_key(), &list, |_| {
                replacement.map_or(Ok(()), |bytes| fs::write(&list, bytes))
            })
        };
        let error = attempt(Some(signed(2))).unwrap_err();
        assert_eq!(error.to_string(), "trial-state-changed");
        attempt(None).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn device_trees_links_and_an_overfull_volume_are_refused() {
        assert!(Volumes::open(Path::new("/dev")).is_err());
        assert!(Volumes::open(Path::new("/proc/self")).is_err());
        let dir = std::env::temp_dir().join(format!("volumes-{}", std::process::id()));
        let volumes = Volumes::create(&dir).unwrap();
        let mut update = volumes.update(Slot::B, Part::Fit).unwrap();
        update.file.set_len(MAX_FIT_BYTES.into()).unwrap();
        update.at = MAX_FIT_BYTES.into();
        assert!(update.write(&[0]).is_err());
        let path = volumes.path(Slot::B, Part::Fit);
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(volumes.path(Slot::A, Part::Fit), &path).unwrap();
        assert!(volumes.update(Slot::B, Part::Fit).is_err());
        assert!(volumes.read_back(Slot::B).is_err());
        let link = dir.with_extension("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(Volumes::open(&link).is_err());
        fs::remove_file(link).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
