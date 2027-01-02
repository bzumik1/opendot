use super::Core;
use super::journal::{self, Back, FILES, Journal, Phase, Second, SecondState};
use super::reread::{COMPARED, Change, compare};
use super::start::open_pinned;
use crate::api::{Outcome, Part, PlugWhy, ProblemKind, SimpleProblem, Stop};
use crate::core::backup::{
    BackupUbi, ecc_offsets, part_path, read_manifest, run_backup, ubi_source, verify_backup,
};
use crate::core::bytes::{nonce, sha};
use crate::core::identify::{Check, IDME_VOLUME, Identity, UNNAMED, contested, identify};
use crate::core::journal::Manifest;
use crate::core::plan::Plan;
use crate::core::record::decode_record;
use crate::core::store::{Store, copy_file, plain_digest};
use crate::core::ubi::{UbiMap, check_ubi, choose_ubi, peb_of, read_volume};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub use super::journal::SAVED;
pub const MANIFEST: &str = "backup/manifest.json";

fn another() -> Stop {
    Stop::new(
        "E_DEVICE",
        "This is not the Echo that the installation began with.",
    )
}

fn excused(check: &Check, damaged: &BTreeSet<String>) -> bool {
    if check.id == "volume-table" {
        return check.detail.split("; ").all(|fault| {
            damaged
                .iter()
                .any(|name| fault == format!("volume {name} has upd_marker 1"))
        });
    }
    check.id.strip_prefix("rollback-").is_some_and(|name| {
        name.starts_with("uboot_")
            && damaged.contains(name)
            && check.detail == "anti-rollback-version not readable"
    })
}

fn broken_backup() -> Stop {
    Stop::new(
        "E_BACKUP",
        "A saved file of the backup is missing or damaged. Nothing is written from it.",
    )
}

fn copy_error(stop: Stop) -> Stop {
    Stop::new("E_COPY", stop.text)
}

fn failed(identity: &Identity) -> Vec<String> {
    let failed = identity.checks.iter().filter(|check| !check.ok);
    failed.map(|check| check.id.clone()).collect()
}

pub(super) fn whole_manifest(dump: &Store) -> Outcome<Manifest> {
    read_manifest(dump)?
        .filter(|manifest| manifest.complete)
        .ok_or_else(|| Stop::new("E_BACKUP", "The backup is not complete."))
}

enum Doubt {
    Failed(Stop),
    Unsure(Vec<String>),
}

impl From<Stop> for Doubt {
    fn from(stop: Stop) -> Doubt {
        if stop.code == "E_UNEXPECTED" {
            Doubt::Unsure(vec!["flash".to_owned()])
        } else {
            Doubt::Failed(stop)
        }
    }
}

fn sound_map(
    plan: &Plan,
    source: &BackupUbi,
    manifest: &Manifest,
    names: &[&str],
) -> Result<UbiMap, Doubt> {
    let ecc = ecc_offsets(plan, manifest);
    let map = choose_ubi(plan, source)?;
    let volumes = contested(plan, source, &ecc, &map, names).map_err(Doubt::Failed)?;
    if !volumes.is_empty() {
        return Err(Doubt::Unsure(volumes));
    }
    check_ubi(plan, source, &map, &ecc)?;
    Ok(map)
}

impl Core {
    pub(super) fn folder(&self, name: &str) -> Outcome<Store> {
        Store::open_session(&self.store().root().join(name))
    }

    pub(super) fn dump_folder(&self) -> String {
        format!("dump-{}", self.journal.dump)
    }

    fn fresh_flasher(&mut self) -> Outcome<()> {
        if self.od()?.hello()?.attached {
            self.planned = true;
            self.plug_cycle(PlugWhy::Again)?;
        }
        Ok(())
    }

    fn dump(&mut self, store: &Store) -> Outcome<()> {
        let plan = self.setup.plan.clone();
        let boot = self.boot.clone().unwrap_or_default();
        let mut od = self.link.take().ok_or_else(crate::core::stop::link_lost)?;
        let result = (|| {
            let manifest = run_backup(
                &plan,
                &mut od,
                store,
                &boot,
                &mut |done, total| self.work(Part::Reading, done, total),
                &mut || Ok(()),
            )?;
            let total = manifest.parts.len() as u64;
            for (index, part) in manifest.parts.iter().enumerate() {
                self.work(Part::ReadingAgain, index as u64, total);
                let mut attempt = 0;
                loop {
                    let read = od.nand(part.mtd, part.offset, part.length)?;
                    od.remove("chunk")?;
                    if read.sha256 == part.sha256 {
                        break;
                    }
                    attempt += 1;
                    if attempt > 2 {
                        return Err(Stop::new(
                            "E_HASH",
                            format!(
                                "The flash does not read the same twice at {}.",
                                part_path(part.mtd, part.index)
                            ),
                        ));
                    }
                }
            }
            Ok(())
        })();
        self.link = Some(od);
        result
    }

    pub(super) fn read(&mut self) -> Outcome<()> {
        if !self.flasher()? {
            return Ok(());
        }
        self.fresh_flasher()?;
        let store = self.folder(&self.dump_folder())?;
        self.dump(&store)?;
        self.journal.nand_start = false;
        self.advance(Phase::Identify)
    }

    fn identity(&mut self, store: &Store) -> Outcome<Identity> {
        let plan = self.setup.plan.clone();
        self.work(Part::Identify, 0, 0);
        identify(&plan, store, &mut |done, total| {
            self.work(Part::Identify, done, total)
        })
    }

    pub(super) fn differs(&mut self, checks: Vec<String>) -> Stop {
        self.view.problem = Some(SimpleProblem {
            code: "E_DEVICE".to_owned(),
            kind: ProblemKind::Help,
            checks,
            interrupted: false,
        });
        Stop::new(
            "E_DEVICE",
            "This Echo has other software than the installer knows.",
        )
    }

    fn uncertain(&mut self, checks: Vec<String>) -> Stop {
        let kind = if checks.iter().any(|check| check == UNNAMED) {
            ProblemKind::Help
        } else {
            ProblemKind::Retry
        };
        self.view.problem = Some(SimpleProblem {
            code: "E_BACKUP".to_owned(),
            kind,
            checks,
            interrupted: false,
        });
        Stop::new(
            "E_BACKUP",
            "A part of the flash in the backup has a damaged or doubled block and it is not certain what it holds. Nothing is written.",
        )
    }

    fn saved_identity(&self, dump: u32, current: Option<&Store>) -> Option<Identity> {
        if dump == self.journal.dump
            && let Some(store) = current
        {
            return identify(&self.setup.plan, store, &mut |_, _| {}).ok();
        }
        let path = self.store().root().join(format!("dump-{dump}"));
        if !path.is_dir() {
            return None;
        }
        let store = Store::open_session(&path).ok()?;
        identify(&self.setup.plan, &store, &mut |_, _| {}).ok()
    }

    pub(super) fn resume_identity(&mut self) {
        let state = &self.journal;
        if state.unit.is_none() || state.unit_locked || state.written {
            return;
        }
        match state.phase {
            Phase::Read => {
                let rejected = state.problem.as_ref().is_some_and(|problem| {
                    problem.code == "E_BACKUP" && !problem.checks.is_empty()
                });
                let path = self.store().root().join(self.dump_folder());
                let pending = path
                    .symlink_metadata()
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
                if rejected && pending && state.dump > 1 {
                    self.reconcile_unit(state.dump - 1, None);
                } else {
                    self.journal.unit_locked = true;
                }
            }
            Phase::Identify => self.journal.unit_locked = true,
            _ => {}
        }
    }

    fn only_disputed(&self, last: u32, current: Option<&Store>) -> bool {
        if self.journal.dump_sum.is_some()
            && (self.journal.phase < Phase::Second
                || last != self.journal.dump
                || !current.is_some_and(|dump| self.matches_manifest(dump)))
        {
            return false;
        }
        last > 0
            && (1..=last).rev().all(|dump| {
                self.saved_identity(dump, current).is_some_and(|identity| {
                    identity.unclear.iter().any(|name| name == IDME_VOLUME)
                        && !identity.unclear.iter().any(|name| name == "flash")
                })
            })
    }

    fn reconcile_unit(&mut self, last: u32, current: Option<&Store>) {
        if self.journal.unit.is_none() || self.journal.unit_locked || self.journal.written {
            return;
        }
        if !self.certain && self.only_disputed(last, current) {
            self.journal.unit = None;
        } else {
            self.journal.unit_locked = true;
        }
    }

    fn reject_dump<T>(&mut self, dump: &Store, checks: Vec<String>) -> Outcome<T> {
        self.new_dump(Some(dump))?;
        Err(self.uncertain(checks))
    }

    fn certain_map(&mut self, dump: &Store) -> Outcome<UbiMap> {
        let plan = self.setup.plan.clone();
        let manifest = whole_manifest(dump)?;
        let source = ubi_source(&plan, dump, &manifest)?;
        match sound_map(&plan, &source, &manifest, &SAVED) {
            Ok(map) => {
                self.certain = true;
                Ok(map)
            }
            Err(Doubt::Failed(stop)) => Err(stop),
            Err(Doubt::Unsure(checks)) => self.reject_dump(dump, checks),
        }
    }

    fn doubtful(&mut self, doubt: Doubt) -> Stop {
        match doubt {
            Doubt::Failed(stop) => stop,
            Doubt::Unsure(checks) => self.uncertain(checks),
        }
    }

    fn same_unit(&mut self, identity: &Identity) -> Outcome<String> {
        let Some(found) = identity.fingerprint.clone() else {
            return Err(self.differs(vec!["volume-table".to_owned()]));
        };
        if self
            .journal
            .unit
            .as_ref()
            .is_some_and(|unit| *unit != found)
        {
            return Err(another());
        }
        Ok(found)
    }

    pub(super) fn identify(&mut self) -> Outcome<()> {
        let store = self.folder(&self.dump_folder())?;
        let identity = match self.identity(&store) {
            Ok(identity) => identity,
            Err(stop) => {
                self.journal.unit_locked = self.journal.unit.is_some();
                self.advance(Phase::Read)?;
                return Err(stop);
            }
        };
        if !identity.unclear.is_empty() {
            return self.reject_dump(&store, identity.unclear);
        }
        if !identity.known() {
            self.new_dump(Some(&store))?;
            return Err(self.differs(failed(&identity)));
        }
        self.journal.unit = Some(self.same_unit(&identity)?);
        self.journal.unit_locked = true;
        self.advance(Phase::Save)?;
        self.judged = true;
        Ok(())
    }

    pub(super) fn later_dump(&mut self) -> Outcome<()> {
        self.fresh_flasher()?;
        self.journal.later += 1;
        self.persist()?;
        let store = self.folder(&format!("later-{}", self.journal.later))?;
        self.dump(&store)?;
        let identity = self.identity(&store)?;
        if !identity.unclear.is_empty() && !self.journal.written {
            return Err(self.uncertain(identity.unclear));
        }
        let failed: Vec<String> = identity
            .checks
            .iter()
            .filter(|check| !check.ok && !excused(check, &self.journal.damaged))
            .map(|check| check.id.clone())
            .collect();
        if identity.checks.is_empty() || !failed.is_empty() {
            return Err(self.differs(failed));
        }
        if identity.unclear.iter().any(|name| name == IDME_VOLUME) {
            return Ok(());
        }
        self.same_unit(&identity).map(|_| ())
    }

    pub(super) fn save(&mut self) -> Outcome<()> {
        if !std::mem::take(&mut self.judged) {
            return self.advance(Phase::Identify);
        }
        let dump = self.folder(&self.dump_folder())?;
        let map = self.certain_map(&dump)?;
        let (volumes, list, recorded) = self.extract(&dump, &map)?;
        if recorded {
            self.new_dump(Some(&dump))?;
            return Err(self.differs(vec!["opendot".to_owned()]));
        }
        self.journal.volumes = volumes;
        self.journal.factory_list = Some(sha(&list));
        self.journal.idme_peb =
            peb_of(&self.setup.plan, &map, "idme_nand", 0).map(|peb| peb as u32);
        self.journal.dump_sum = Some(sha(&dump.load(MANIFEST, None)?));
        self.advance(Phase::Second)
    }

    fn extract(
        &mut self,
        dump: &Store,
        map: &UbiMap,
    ) -> Outcome<(BTreeMap<String, String>, Vec<u8>, bool)> {
        let plan = self.setup.plan.clone();
        let store = self.store();
        let leb = plan.limits.leb;
        let mut records = Vec::with_capacity(2 * leb);
        let manifest = whole_manifest(dump)?;
        let source = ubi_source(&plan, dump, &manifest)?;
        let mut volumes = BTreeMap::new();
        let mut list = String::new();
        for (index, name) in SAVED.into_iter().enumerate() {
            self.work(Part::Copying, index as u64, SAVED.len() as u64);
            let path = format!("factory/{name}.bin");
            let mut writer = store.create(&path)?;
            let hash = read_volume(&plan, &source, map, name, &mut |data| {
                if name == "cache" {
                    records.extend_from_slice(&data[..data.len().min(2 * leb - records.len())]);
                }
                writer.write(data)
            })?;
            writer.close()?;
            let back = store
                .open(&path)?
                .ok_or_else(|| crate::core::store::missing(&path))?;
            if back.size() != plan.capacity(name)? as u64
                || plain_digest(back.as_ref())?.sha256 != hash.sha256
            {
                return Err(Stop::new(
                    "E_DISK",
                    "A saved volume could not be read back from the disk.",
                ));
            }
            list.push_str(&format!("{}  {name}.bin\n", hash.sha256));
            volumes.insert(name.to_owned(), hash.sha256);
        }
        let unit = self.journal.unit.clone().ok_or_else(another)?;
        let line = format!("{}\n", sha(format!("opendot-save {unit}").as_bytes()));
        list.push_str(&format!("{}  unit\n", sha(line.as_bytes())));
        store.save("factory/SHA256SUMS", list.as_bytes())?;
        if store.load("factory/SHA256SUMS", None)? != list.as_bytes() {
            return Err(Stop::new(
                "E_DISK",
                "The list of the saved volumes could not be read back from the disk.",
            ));
        }
        let recorded = records
            .chunks(leb)
            .any(|copy| decode_record(copy).is_some());
        Ok((volumes, list.into_bytes(), recorded))
    }

    pub(super) fn new_dump(&mut self, current: Option<&Store>) -> Outcome<()> {
        self.reconcile_unit(self.journal.dump, current);
        self.next_dump(Phase::Read)
    }

    fn next_dump(&mut self, phase: Phase) -> Outcome<()> {
        self.journal.second = Second::default();
        self.journal.dump += 1;
        self.journal.acceptance = None;
        self.journal.accepting = None;
        self.journal.nand_start = false;
        self.certain = false;
        self.advance(phase)
    }

    fn unchanged(&mut self) -> Outcome<bool> {
        if self.journal.phase == Phase::Cycle2 {
            return Ok(true);
        }
        self.journal.nand_start = false;
        if self.journal.phase == Phase::Access {
            self.advance(Phase::VerifyFactory)?;
            return Ok(false);
        }
        self.persist()?;
        Ok(true)
    }

    pub(super) fn read_again(&mut self) -> Outcome<bool> {
        if self.compared.is_some() && self.compared == self.boot {
            return self.unchanged();
        }
        self.fresh_flasher()?;
        let plan = self.setup.plan.clone();
        let before = self.accepted_dump()?;
        let after = self.folder(&format!("dump-{}", self.journal.dump + 1))?;
        self.dump(&after)?;
        let identity = self.identity(&after)?;
        if !identity.unclear.is_empty() {
            return Err(self.uncertain(identity.unclear));
        }
        if !identity.known() {
            return Err(self.differs(failed(&identity)));
        }
        self.same_unit(&identity)?;
        let manifest = whole_manifest(&after)?;
        let source = ubi_source(&plan, &after, &manifest)?;
        let map = sound_map(&plan, &source, &manifest, &COMPARED)
            .map_err(|doubt| self.doubtful(doubt))?;
        match compare(&plan, &before, &after, &map)? {
            Change::Nothing => {
                self.compared = self.boot.clone();
                self.unchanged()
            }
            Change::Known => {
                self.journal.unit_locked = true;
                self.next_dump(Phase::Identify)?;
                Ok(false)
            }
            Change::Foreign(names) => Err(self.differs(names)),
        }
    }

    pub(super) fn saved(&self, name: &str) -> Outcome<Vec<u8>> {
        self.saved_in(&self.store(), name)
    }

    fn saved_in(&self, store: &Store, name: &str) -> Outcome<Vec<u8>> {
        let limit = self.setup.plan.capacity(name)? as u64;
        store
            .load(&format!("factory/{name}.bin"), Some(limit))
            .ok()
            .filter(|data| self.journal.volumes.get(name) == Some(&sha(data)))
            .ok_or_else(broken_backup)
    }

    pub(super) fn saved_list(&self) -> Outcome<Vec<u8>> {
        self.list_in(&self.store())
    }

    fn list_in(&self, store: &Store) -> Outcome<Vec<u8>> {
        store
            .load("factory/SHA256SUMS", Some(65536))
            .ok()
            .filter(|data| self.journal.factory_list.as_ref() == Some(&sha(data)))
            .ok_or_else(broken_backup)
    }

    fn matches_manifest(&self, dump: &Store) -> bool {
        dump.load(MANIFEST, Some(1_048_576))
            .is_ok_and(|data| self.journal.dump_sum.as_ref() == Some(&sha(&data)))
    }

    fn check_dump(&self, dump: &Store) -> Outcome<()> {
        if !self.matches_manifest(dump) {
            return Err(broken_backup());
        }
        verify_backup(&self.setup.plan, dump, &mut |_, _| {})
            .map(|_| ())
            .map_err(|_| broken_backup())
    }

    fn check_saved(&self, store: &Store, dump: &Store) -> Outcome<()> {
        self.check_dump(dump)?;
        for name in SAVED {
            self.saved_in(store, name)?;
        }
        self.list_in(store).map(|_| ())
    }

    pub(super) fn verify_saved(&mut self) -> Outcome<()> {
        let checked = self.folder(&self.dump_folder()).and_then(|dump| {
            self.check_saved(&self.store(), &dump)?;
            Ok(dump)
        });
        if checked.is_err() && !self.journal.written {
            if self.journal.acceptance.is_some() {
                return self.extract_again();
            }
            self.new_dump(None)?;
        }
        let dump = checked?;
        if !self.journal.written && !self.certain {
            self.certain_map(&dump)?;
        }
        Ok(())
    }

    fn accepted_dump(&mut self) -> Outcome<Store> {
        let dump = self.folder(&self.dump_folder())?;
        self.check_dump(&dump)?;
        if !self.certain {
            self.certain_map(&dump)?;
        }
        Ok(dump)
    }

    fn extract_again(&mut self) -> Outcome<()> {
        let dump = self.accepted_dump()?;
        let map = self.certain_map(&dump)?;
        let (volumes, list, _) = self.extract(&dump, &map)?;
        if volumes != self.journal.volumes || self.journal.factory_list != Some(sha(&list)) {
            return Err(broken_backup());
        }
        Ok(())
    }

    pub(super) fn recovery_copy(&mut self) -> Outcome<bool> {
        if self.journal.second.state != SecondState::Done {
            return Ok(self.journal.second.state == SecondState::Declined);
        }
        let folder = self.journal.second.folder.clone().unwrap_or_default();
        let folder = Path::new(&folder);
        if !folder.join("factory/SHA256SUMS").is_file() {
            return Ok(false);
        }
        let Ok(to) = Store::open_session(folder) else {
            return Ok(false);
        };
        let session = self.store();
        for path in FILES {
            self.own(path)?;
            if copy_file(&session, &to, path).is_err() {
                return Ok(false);
            }
        }
        if self.check_copy(&to, folder).is_err() {
            return Ok(false);
        }
        let now = &self.journal;
        let mut recovery = Journal {
            phase: Phase::Restore,
            release: now.release.clone(),
            unit: now.unit.clone(),
            idme_peb: now.idme_peb,
            dump: now.dump,
            dump_sum: now.dump_sum.clone(),
            volumes: now.volumes.clone(),
            factory_list: now.factory_list.clone(),
            files: now.files.clone(),
            mac: now.mac.clone(),
            damaged: SAVED.map(str::to_owned).into(),
            attached: true,
            written: true,
            nand_start: true,
            recovery: true,
            restore: Some(Back {
                from: Phase::VerifyAll,
                volumes_done: false,
                redone: false,
                verified: false,
            }),
            ..Journal::new()
        };
        let written = journal::write(&to, &mut recovery).is_ok();
        if written {
            self.observe(&to, recovery.phase);
        }
        Ok(written)
    }

    fn check_copy(&mut self, to: &Store, folder: &Path) -> Outcome<()> {
        let pinned = self.journal.release.clone().ok_or_else(broken_backup)?;
        open_pinned(&self.setup.plan, to, &self.setup.floor, &pinned, true)?;
        let dump = Store::open_session(&folder.join(self.dump_folder()))?;
        self.check_saved(to, &dump)?;
        for path in FILES {
            to.load(path, Some(65536))
                .ok()
                .filter(|data| self.journal.files.get(path) == Some(&sha(data)))
                .ok_or_else(broken_backup)?;
        }
        Ok(())
    }

    fn kept_files(&self) -> Outcome<Vec<(String, Vec<String>)>> {
        let dump = self.folder(&self.dump_folder())?;
        let manifest = read_manifest(&dump)?.ok_or_else(broken_backup)?;
        let mut backup = vec![
            "backup/manifest.json".to_owned(),
            "backup/SHA256SUMS".to_owned(),
        ];
        backup.extend(
            manifest
                .parts
                .iter()
                .map(|part| part_path(part.mtd, part.index)),
        );
        let mut own: Vec<String> = SAVED
            .iter()
            .map(|name| format!("factory/{name}.bin"))
            .collect();
        own.extend(["factory/SHA256SUMS", "release.json", "release.sig"].map(str::to_owned));
        own.extend(
            self.release_roles()
                .into_iter()
                .map(|role| format!("release/{role}")),
        );
        Ok(vec![(self.dump_folder(), backup), (String::new(), own)])
    }

    pub(super) fn second_copy(&mut self, id: &str) -> Outcome<()> {
        self.verify_saved()?;
        let session = self.store();
        let disk = self
            .setup
            .outside
            .disks
            .list(session.root())
            .into_iter()
            .find(|disk| disk.id == id)
            .ok_or_else(|| Stop::new("E_COPY", "This disk is not there any more."))?;
        let sound = std::fs::symlink_metadata(&disk.path).is_ok_and(|meta| meta.is_dir())
            && std::fs::canonicalize(&disk.path).is_ok_and(|path| path == disk.path)
            && !disk.path.starts_with(session.root());
        if !sound {
            return Err(Stop::new("E_COPY", "This disk cannot be used."));
        }
        let groups = self.kept_files().map_err(copy_error)?;
        let mut needed = 0u64;
        for (folder, files) in &groups {
            for file in files {
                let size = std::fs::metadata(session.root().join(folder).join(file))
                    .map_or(0, |meta| meta.len());
                needed = needed.saturating_add(size);
            }
        }
        if disk.free < needed {
            return Err(Stop::new("E_DISK", "The disk has not enough free space."));
        }
        let target = disk.path.join(format!("opendot-backup-{}", &nonce()[..8]));
        let total: u64 = groups.iter().map(|(_, files)| files.len() as u64).sum();
        let mut done = 0;
        for (folder, files) in &groups {
            let from = if folder.is_empty() {
                None
            } else {
                Some(self.folder(folder).map_err(copy_error)?)
            };
            let from: &Store = from.as_ref().unwrap_or(&session);
            let to = Store::open_session(&target.join(folder)).map_err(copy_error)?;
            for file in files {
                self.work(Part::Copying, done, total);
                copy_file(from, &to, file).map_err(copy_error)?;
                let digest = |store: &Store| -> Outcome<String> {
                    let source = store
                        .open(file)?
                        .ok_or_else(|| crate::core::store::missing(file))?;
                    Ok(plain_digest(source.as_ref())?.sha256)
                };
                if digest(from).map_err(copy_error)? != digest(&to).map_err(copy_error)? {
                    return Err(Stop::new(
                        "E_COPY",
                        "The second copy differs from the first.",
                    ));
                }
                done += 1;
            }
        }
        self.journal.second.state = SecondState::Done;
        self.journal.second.folder = Some(target.to_string_lossy().into_owned());
        self.advance(Phase::Form)
    }
}
