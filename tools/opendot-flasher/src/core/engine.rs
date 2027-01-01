use crate::api::{
    Action, Back, Backend, Busy, Hardware, KeyMode, KeyState, LinkKind, Mirror, Mode, Outcome,
    Releases, Snapshot, Stamped, StepInput, Stop,
};
use crate::core::backup::{
    ecc_offsets, identity_check, part_path, read_manifest, run_backup, ubi_source, verify_backup,
};
use crate::core::bl2::{First, first_copy};
use crate::core::bytes::{clean, hex, is_hex, random, sha, text};
use crate::core::fastboot::Fastboot;
use crate::core::fdt::fdt_size;
use crate::core::identify::{UNNAMED, contested};
use crate::core::journal::{
    CopyState, FileEntry, Journal, KeysChoice, Manifest, PackageChoice, Presaved, Provision,
    ReportEntry, StageFile, new_journal, read_journal, write_journal,
};
use crate::core::keys::{
    EnrolmentFiles, Seed, api_key_file, check_enrolment, check_hex_key, check_name, check_settings,
    mac_hash, noise_key, normal_mac, pkcs8, public_hex, read_api_key, ssh_private, ssh_public,
};
use crate::core::od1::{Hello, JobResult, Od1, Tuning};
use crate::core::package::{
    FIT, Halves, PACKAGE_FILES, SYSTEM, UBOOTS, Uboot, UbootSums, boot_fits, check_approved,
    check_uboot, check_version, open_approved, parse_sums, version_ok,
};
use crate::core::plan::{Expect, FitKind, Plan, Slot, Step, StepKind};
use crate::core::record::{Builds, plan_record, read_record, record_image};
use crate::core::report::{COPY_B, Known, Report, judge_report, parse_report};
use crate::core::simple;
use crate::core::stop::{is_link, plain};
use crate::core::store::{Store, copy_file, digest_source, plain_digest};
use crate::core::ubi::{
    IdmeCheck, RawSource, UbiMap, check_ubi, choose_ubi, image_length, peb_of, read_volume,
    scan_ubi,
};
use crate::core::uboot::{inspect_pair, inspect_single};
use std::collections::BTreeMap;
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

const DEVICE_KINDS: [StepKind; 7] = [
    StepKind::Attach,
    StepKind::Presave,
    StepKind::Provision,
    StepKind::Write,
    StepKind::WritePair,
    StepKind::VerifyPair,
    StepKind::Leave,
];
const LOG_LINES: usize = 300;
const OTA: [&str; 5] = [
    "approver.pub",
    "control.pub",
    "controller.pub",
    "device.seed",
    "install.pub",
];
const PUBLIC: [&str; 4] = [
    "approver.pub",
    "controller.pub",
    "install.pub",
    "control.pub",
];
const OPTIONAL: [(&str, u64); 2] = [("ha-ca.pem", 65536), ("satellite.args", 4096)];
const BEGINS_WITH_B: &str = "The first start program of this Echo (BL2) is set to begin with copy B of U-Boot. The installation has to see copy A start, so it cannot be done safely on this Echo. Nothing was written.";
const NOT_KEPT: &str = "This could not be saved in the session folder. Do not close the program: make the folder writable or free some space, then use the way back.";
const EARLIER: &str = "An earlier installation wrote keys to this Echo and kept the settings from before it. Once new keys are written, the way back brings back those settings";
const SETTINGS: &str = "keys/stage/satellite.args";
pub const LEFT: &str = "NOT RESTORED userdata/opendot, the Echo has no first backup any more and its settings differ from the saved ones";
const FIRST: &str = "presave/first.tar";
const DIFFERS: &str =
    "opendot-flash: REFUSED: userdata holds no first backup, and userdata/opendot differs from ";
const OTHER_ECHO: &str =
    "This is not the Echo of this session. This tool changed none of its volumes.";
const NO_FIRST_BACKUP: &str =
    "opendot-flash: REFUSED: userdata holds no first backup, provision has changed nothing";
const FIRST_BACKUP: &str = "first backup of userdata/opendot";
const FLASH_LINE: &str = "opendot-flash: ";
const SUMS_LIMIT: u64 = 1_048_576;
const APPROVED_LIMIT: u64 = 16384;

pub fn hide(line: &str) -> String {
    let words: Vec<&str> = line.split(' ').collect();
    let mut out: Vec<String> = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let before = |back: usize| index.checked_sub(back).map_or("", |at| words[at]);
        let names = before(1) == "unit"
            || (before(1) == "is" && before(2) == "fingerprint")
            || (before(1) == "bytes" && before(3) == "idme_nand");
        out.push(match word.get(..64) {
            Some(sum) if names && is_hex(sum, 64) => format!("(not shown){}", &word[64..]),
            _ => (*word).to_owned(),
        });
    }
    out.join(" ")
}

fn shown(line: &str) -> String {
    clean(&hide(line).replace(FLASH_LINE, ""), 200)
}

fn bare(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\r', '\n'])
}

pub(crate) fn passed(outcome: JobResult, wanted: &[String]) -> Outcome<JobResult> {
    let missing = wanted
        .iter()
        .any(|line| !outcome.lines.contains(&format!("{FLASH_LINE}{line}")));
    if outcome.code != Some(0) || missing {
        let reason = outcome
            .lines
            .iter()
            .rev()
            .find(|line| line.contains("REFUSED") || line.contains("FAILED"))
            .or(outcome.lines.last())
            .map_or("no answer", String::as_str);
        let code = if outcome.code.is_none() {
            "E_NOJOB"
        } else {
            "E_FLASH"
        };
        return Err(Stop::new(code, hide(reason).replace(FLASH_LINE, "")));
    }
    Ok(outcome)
}

fn read_body(role: &str, body: &mut dyn Read, buffer: &mut [u8]) -> Outcome<()> {
    body.read_exact(buffer).map_err(|error| match error.kind() {
        std::io::ErrorKind::UnexpectedEof => {
            Stop::new("E_SIZE", format!("{role} has an unexpected size."))
        }
        std::io::ErrorKind::ConnectionAborted => {
            Stop::new("E_FILE", "The file was not taken, its page is gone.")
        }
        _ => Stop::new("E_DISK", "The file could not be read."),
    })
}

struct FirstBackup {
    file: String,
    bytes: u64,
    sha256: String,
}

pub fn helper_lines(tool: &[u8]) -> Vec<String> {
    let file = "/tmp/opendot-reboot-arg";
    let mut lines = vec![format!(": > {file}; chmod 700 {file}")];
    for part in tool.chunks(200) {
        let body: String = part.iter().map(|byte| format!("\\{byte:03o}")).collect();
        lines.push(format!("printf '{body}' >> {file}"));
    }
    let sum = sha(tool);
    lines.push(format!(
        "[ \"$(sha256sum < {file} | cut -c1-64)\" = {sum} ] && echo HELPER OK || echo HELPER DAMAGED"
    ));
    lines.push(format!(
        "sync; [ \"$(sha256sum < {file} | cut -c1-64)\" = {sum} ] && {file} try-b"
    ));
    lines
}

struct Shared {
    state: Mutex<(Snapshot, u64)>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, (Snapshot, u64)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn replace(&self, snapshot: Snapshot) {
        let mut guard = self.lock();
        guard.0 = snapshot;
        guard.1 += 1;
        self.changed.notify_all();
    }

    fn update(&self, change: impl FnOnce(&mut Snapshot)) {
        let mut guard = self.lock();
        change(&mut guard.0);
        guard.1 += 1;
        self.changed.notify_all();
    }
}

struct Ui {
    shared: Arc<Shared>,
    busy: Option<Busy>,
    log: Vec<String>,
    error: Option<Stop>,
}

impl Ui {
    fn note(&mut self, line: &str) {
        self.log.push(clean(&hide(line), 300));
        if self.log.len() > LOG_LINES {
            let extra = self.log.len() - LOG_LINES;
            self.log.drain(..extra);
        }
        let log = self.log.clone();
        self.shared.update(|snapshot| snapshot.log = log);
    }

    fn working(&mut self, label: &str, done: u64, total: u64, danger: bool) {
        let busy = Busy {
            label: label.to_owned(),
            done,
            total,
            danger,
        };
        self.busy = Some(busy.clone());
        self.shared.update(|snapshot| snapshot.busy = Some(busy));
    }
}

enum Link {
    None,
    Fastboot(Box<Fastboot>),
    Serial(Box<Od1>),
}

impl Link {
    fn kind(&self) -> LinkKind {
        match self {
            Link::None => LinkKind::None,
            Link::Fastboot(_) => LinkKind::Fastboot,
            Link::Serial(_) => LinkKind::Serial,
        }
    }

    fn serial(&mut self) -> Outcome<&mut Od1> {
        match self {
            Link::Serial(device) => Ok(device),
            _ => Err(Stop::new(
                "E_LINK",
                "Connect to the flasher on the Echo first.",
            )),
        }
    }

    fn fastboot(&mut self) -> Outcome<&mut Fastboot> {
        match self {
            Link::Fastboot(device) => Ok(device),
            _ => Err(Stop::new("E_LINK", "Connect to U-Boot on the Echo first.")),
        }
    }
}

#[derive(Default)]
struct Present {
    flasher: bool,
    versions: Vec<String>,
    approved: bool,
    uboots: Vec<String>,
    key_files: Vec<String>,
    helper: Vec<String>,
}

struct Work {
    plan: Arc<Plan>,
    store: Arc<Store>,
    second: Option<Arc<Store>>,
    hardware: Arc<dyn Hardware>,
    tuning: Tuning,
    journal: Journal,
    saved: Journal,
    bar_kept: bool,
    broken: bool,
    link: Link,
    ui: Ui,
    shared: Arc<Shared>,
    kit_checked: bool,
    judged: bool,
    stamped: Option<Stamped>,
    open_boot: Option<String>,
    present: Present,
    mirrored: bool,
    unit: Option<String>,
}

pub struct Engine {
    shared: Arc<Shared>,
    hardware: Arc<dyn Hardware>,
    work: Mutex<Work>,
}

fn broken() -> Stop {
    Stop::new(
        "E_UNEXPECTED",
        "The program has an internal error. Leave the Echo and its cable as they are, end the program and start it again with the same folder.",
    )
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn noop(_: u64) {}

fn certain(plan: &Plan, source: &dyn RawSource, ecc: &[u64], map: &UbiMap) -> Outcome<()> {
    let writable: Vec<&str> = plan.writable.iter().map(String::as_str).collect();
    let volumes = contested(plan, source, ecc, map, &writable)?;
    if volumes.is_empty() {
        return Ok(());
    }
    let names = volumes.join(", ");
    let text = if volumes.iter().any(|name| name == UNNAMED) {
        format!(
            "The backup is not certain ({names}): the flash holds data, and nothing shows to which volume it belongs. Nothing is written. A new backup or a normal start of the Echo will probably not solve this."
        )
    } else {
        format!(
            "It is not certain what {names} holds: the backup has a damaged or doubled block there. Nothing is written. Letting the Echo start normally once may help. Then begin again in a new session folder."
        )
    };
    Err(Stop::new("E_UNCERTAIN", text))
}

impl Engine {
    pub fn open(
        session: PathBuf,
        second: Option<PathBuf>,
        hardware: Arc<dyn Hardware>,
        plan: Arc<Plan>,
        tuning: Tuning,
    ) -> Outcome<Engine> {
        let store = Arc::new(Store::open_session(&session)?);
        let second = match second {
            Some(path) => Some(Arc::new(Store::open_session(&path)?)),
            None => None,
        };
        if store.open(simple::journal::NAME)?.is_some() {
            return Err(Stop::new("E_SESSION", simple::journal::FOREIGN));
        }
        let found = read_journal(&plan, &store)?;
        let fresh = found.is_none();
        let journal = found.unwrap_or_else(new_journal);
        if fresh && store.open("backup/manifest.json")?.is_some() {
            return Err(Stop::new(
                "E_SESSION",
                "This folder holds a backup but no session.json. Choose the journal too, or use a new folder.",
            ));
        }
        let shared = Arc::new(Shared {
            state: Mutex::new((placeholder(), 0)),
            changed: Condvar::new(),
        });
        let mut work = Work {
            plan,
            store,
            second,
            hardware: hardware.clone(),
            tuning,
            saved: journal.clone(),
            bar_kept: true,
            broken: false,
            journal,
            link: Link::None,
            ui: Ui {
                shared: shared.clone(),
                busy: None,
                log: Vec::new(),
                error: None,
            },
            shared: shared.clone(),
            kit_checked: false,
            judged: false,
            stamped: None,
            open_boot: None,
            present: Present::default(),
            mirrored: false,
            unit: None,
        };
        if fresh {
            work.persist()?;
        }
        work.follow();
        work.refresh()?;
        work.changed();
        Ok(Engine {
            shared,
            hardware,
            work: Mutex::new(work),
        })
    }

    pub fn opened_flash(&self) -> bool {
        self.work
            .try_lock()
            .map_or(true, |work| work.journal.attached)
    }

    pub fn look(&self) {
        if self.shared.lock().0.busy.is_some() {
            return;
        }
        let seen = self.hardware.seen();
        if self.shared.lock().0.seen != seen {
            self.shared.update(|snapshot| snapshot.seen = seen);
        }
    }

    fn exclusive<T>(&self, label: &str, job: impl FnOnce(&mut Work) -> Outcome<T>) -> Outcome<T> {
        let mut work = match self.work.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => {
                return Err(Stop::new("E_BUSY", "Another action is still running."));
            }
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        };
        work.exclusive(label, job)
    }
}

pub(crate) fn placeholder() -> Snapshot {
    Snapshot {
        version: 1,
        host: "companion",
        folder: String::new(),
        second: None,
        nonce: String::new(),
        at: String::new(),
        mode: Mode::Forward,
        position: 0,
        rollback: None,
        can_rollback: false,
        can_go_back: false,
        link: LinkKind::None,
        busy: None,
        error: None,
        log: Vec::new(),
        verified: Vec::new(),
        seq: None,
        flasher: false,
        versions: Vec::new(),
        approved: false,
        uboots: Vec::new(),
        pair: false,
        releases: None,
        keys: None,
        key_files: Vec::new(),
        helper: Vec::new(),
        unconfirmed: Vec::new(),
        started: false,
        mirror: Mirror::None,
        kept: true,
        first: None,
        barred: false,
        stamped: None,
        seen: None,
        demo: None,
        simple: None,
        language: None,
    }
}

impl Backend for Engine {
    fn wifi_allowed(&self) -> bool {
        true
    }

    fn snapshot(&self) -> Snapshot {
        self.shared.lock().0.clone()
    }

    fn wait(&self, seen: u64, limit: Duration) -> u64 {
        let end = Instant::now() + limit;
        let mut guard = self.shared.lock();
        while guard.1 <= seen {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            guard = self
                .shared
                .changed
                .wait_timeout(guard, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        guard.1
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        self.exclusive("Working", |work| work.dispatch(action))
    }

    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
        self.exclusive("Reading a file", |work| work.put_file(role, size, body))
    }
}

impl Work {
    fn step(&self) -> &Step {
        self.plan
            .step_at(self.journal.position, self.halves().is_some())
    }

    fn halves(&self) -> Option<&Halves> {
        self.journal.package.as_ref()?.pair.as_ref()
    }

    fn at(&self) -> String {
        match self.journal.mode {
            Mode::Forward => format!("forward/{}", self.step().id),
            Mode::Rollback => format!(
                "rollback/{}",
                match self.journal.rollback {
                    Some(Back::Write) => "write",
                    Some(Back::Leave) => "leave",
                    Some(Back::Check) => "check",
                    Some(Back::Done) => "done",
                    None => "null",
                }
            ),
        }
    }

    fn step_at(&self, id: &str) -> usize {
        self.plan.step_index(id).expect("the plan has this step")
    }

    fn can_go_back(&self) -> bool {
        self.journal.mode == Mode::Forward
            && !self.journal.attached
            && self.journal.position > self.step_at("package")
    }

    fn build(&self) -> Snapshot {
        let journal = &self.journal;
        let seen = self.shared.lock().0.seen;
        Snapshot {
            version: 1,
            host: "companion",
            folder: clean(self.store.label(), 200),
            second: self.second.as_ref().map(|store| clean(store.label(), 200)),
            nonce: journal.nonce.clone(),
            at: self.at(),
            mode: journal.mode,
            position: journal.position,
            rollback: journal.rollback,
            can_rollback: journal.attached && journal.mode == Mode::Forward,
            can_go_back: self.can_go_back(),
            link: self.link.kind(),
            busy: self.ui.busy.clone(),
            error: self.ui.error.clone(),
            log: self.ui.log.clone(),
            verified: journal.verified.clone(),
            seq: journal.seq,
            flasher: self.present.flasher,
            versions: self.present.versions.clone(),
            approved: self.present.approved,
            uboots: self.present.uboots.clone(),
            pair: self.halves().is_some(),
            releases: journal.package.as_ref().map(|choice| Releases {
                a: choice.a.version.clone(),
                b: choice.b.version.clone(),
            }),
            keys: journal.keys.as_ref().map(|keys| KeyState {
                mode: keys.mode,
                device_pub: keys.device_pub.clone(),
            }),
            key_files: self.present.key_files.clone(),
            helper: self.present.helper.clone(),
            unconfirmed: Vec::new(),
            started: journal.started,
            mirror: if journal.copy != Some(CopyState::Done) || journal.mode == Mode::Rollback {
                Mirror::None
            } else if self.mirrored {
                Mirror::Kept
            } else {
                Mirror::Lost
            },
            kept: true,
            first: journal.first,
            barred: journal.barred,
            stamped: self.stamped.clone(),
            seen,
            demo: None,
            simple: None,
            language: None,
        }
    }

    fn changed(&self) {
        self.shared.replace(self.build());
    }

    fn persist(&mut self) -> Outcome<()> {
        self.journal.revision += 1;
        if let Err(stop) = write_journal(&self.store, &self.journal) {
            self.journal = self.saved.clone();
            return Err(stop);
        }
        self.saved = self.journal.clone();
        let journal = self.journal.clone();
        self.twice(|second| write_journal(second, &journal));
        Ok(())
    }

    fn twice(&mut self, work: impl FnOnce(&Store) -> Outcome<()>) {
        let Some(second) = self.second.clone() else {
            return;
        };
        if !self.mirrored || self.journal.copy != Some(CopyState::Done) {
            return;
        }
        if work(&second).is_err() {
            self.mirrored = false;
            self.ui
                .note("The second folder could not be updated. Its backup stays as it was");
        }
    }

    fn own_folder(&self, second: &Store) -> Outcome<()> {
        let journal = &self.journal;
        let theirs = read_journal(&self.plan, second)?;
        if theirs
            .as_ref()
            .is_some_and(|theirs| theirs.nonce != journal.nonce)
        {
            return Err(Stop::new(
                "E_COPY",
                "The second folder belongs to another session. Nothing was changed in it. Choose another folder.",
            ));
        }
        if theirs
            .as_ref()
            .is_some_and(|theirs| theirs.revision > journal.revision)
        {
            return Err(Stop::new(
                "E_COPY",
                "The second folder is further on than this session. Open that folder as the session instead.",
            ));
        }
        let list = |manifest: Option<Manifest>| {
            manifest.map(|manifest| {
                manifest
                    .parts
                    .into_iter()
                    .map(|part| (part.mtd, part.index, part.sha256))
                    .collect::<Vec<_>>()
            })
        };
        let mine = list(read_manifest(&self.store)?);
        let copied = list(read_manifest(second)?);
        let refused = if journal.copy == Some(CopyState::Done) {
            theirs.is_none() || mine != copied
        } else {
            theirs.is_none() && copied.is_some() && mine != copied
        };
        if refused {
            return Err(Stop::new(
                "E_COPY",
                "The second folder does not hold the backup of this session. Nothing was changed in it. Choose the right folder.",
            ));
        }
        Ok(())
    }

    fn copied(&self, manifest: &Manifest) -> Vec<(String, u64, String)> {
        let parts = manifest.parts.iter().map(|part| {
            (
                part_path(part.mtd, part.index),
                part.bytes,
                part.sha256.clone(),
            )
        });
        let files = self
            .journal
            .files
            .iter()
            .filter(|(path, _)| path.starts_with("old/") || path.starts_with("records/back-"))
            .map(|(path, entry)| (path.clone(), entry.bytes, entry.sha256.clone()));
        parts.chain(files).collect()
    }

    fn mend(&mut self, second: &Store) -> Outcome<()> {
        let store = self.store.clone();
        let Some(manifest) = read_manifest(&store)? else {
            return Err(Stop::new(
                "E_COPY",
                "The backup list of this session is missing.",
            ));
        };
        let files = self.copied(&manifest);
        let mut again = 0;
        for (index, (path, bytes, sum)) in files.iter().enumerate() {
            if self.ui.busy.is_some() {
                self.ui.working(
                    "Checking the second folder",
                    index as u64,
                    files.len() as u64,
                    false,
                );
            }
            if second.open(path)?.is_some_and(|copy| copy.size() == *bytes) {
                continue;
            }
            let whole = |folder: &Store| -> Outcome<bool> {
                Ok(match folder.open(path)? {
                    Some(source) => plain_digest(&*source)?.sha256 == *sum,
                    None => false,
                })
            };
            if whole(&store)? {
                copy_file(&store, second, path)?;
            }
            if !whole(second)? {
                return Err(Stop::new(
                    "E_COPY",
                    format!(
                        "The second folder has no whole {path}, and it could not be copied again. Choose another folder, or type ONE COPY to go on without it."
                    ),
                ));
            }
            again += 1;
        }
        let sums = "backup/SHA256SUMS";
        let size = |folder: &Store| -> Outcome<Option<u64>> {
            Ok(folder.open(sums)?.map(|source| source.size()))
        };
        if size(second)? != size(&store)? {
            copy_file(&store, second, sums)?;
        }
        if again > 0 {
            self.ui.note(&format!(
                "{again} files were missing or cut off in the second folder and were copied again"
            ));
        }
        Ok(())
    }

    fn sync(&mut self) -> Outcome<()> {
        let Some(second) = self.second.clone() else {
            return Ok(());
        };
        self.own_folder(&second)?;
        let written = (|| -> Outcome<()> {
            self.mend(&second)?;
            let mut paths: Vec<String> = UBOOTS
                .iter()
                .map(|role| format!("package/{role}"))
                .collect();
            paths.extend(["presave/opendot.tar".to_owned(), FIRST.to_owned()]);
            for path in &paths {
                if self.store.open(path)?.is_some() {
                    copy_file(&self.store, &second, path)?;
                }
            }
            write_journal(&second, &self.journal)
        })();
        if let Err(stop) = written {
            return Err(if stop.code == "E_COPY" {
                stop
            } else {
                Stop::new("E_COPY", "The second folder could not be written.")
            });
        }
        self.mirrored = true;
        Ok(())
    }

    fn follow(&mut self) {
        if self.second.is_none() || self.mirrored || self.journal.copy != Some(CopyState::Done) {
            return;
        }
        if let Err(stop) = self.sync() {
            self.ui.note(&stop.text);
        }
    }

    fn decline(&mut self, phrase: &str) -> Outcome<()> {
        if self.journal.mode != Mode::Forward
            || self.journal.copy != Some(CopyState::Done)
            || self.journal.provision == Provision::Done
        {
            return Err(Stop::new(
                "E_STATE",
                "There is no second copy to give up at this point.",
            ));
        }
        if phrase != "ONE COPY" {
            return Err(Stop::new(
                "E_CONFIRM",
                "Type ONE COPY to go on without the second copy.",
            ));
        }
        self.journal.copy = Some(CopyState::Declined);
        self.mirrored = false;
        self.persist()
    }

    fn paired(&mut self, input: &StepInput) -> Outcome<()> {
        if self.journal.copy != Some(CopyState::Done)
            || self.journal.provision == Provision::Done
            || self.mirrored
        {
            return Ok(());
        }
        if input.phrase.as_deref() == Some("ONE COPY") {
            self.journal.copy = Some(CopyState::Declined);
            return self.persist();
        }
        if self.second.is_some() {
            return self.sync();
        }
        Err(Stop::new(
            "E_COPY",
            "The second folder of this session is not open. Start the program again with --copy-to and that folder, or type ONE COPY to go on without it.",
        ))
    }

    fn exclusive<T>(
        &mut self,
        label: &str,
        job: impl FnOnce(&mut Work) -> Outcome<T>,
    ) -> Outcome<T> {
        if self.broken {
            return Err(broken());
        }
        self.ui.error = None;
        self.ui.working(label, 0, 0, false);
        let result = match catch_unwind(AssertUnwindSafe(|| job(self))) {
            Ok(result) => result,
            Err(_) => {
                self.broken = true;
                Err(broken())
            }
        };
        if let Err(stop) = &result {
            if is_link(stop) {
                self.unlink();
            }
            self.ui.error = Some(Stop::new(&stop.code, clean(&stop.text, 600)));
            let line = format!("{}: {}", stop.code, stop.text);
            self.ui.note(&line);
        }
        self.ui.busy = None;
        self.changed();
        result
    }

    fn refresh(&mut self) -> Outcome<()> {
        let store = self.store.clone();
        let mut versions = Vec::new();
        if store.open("package/SHA256SUMS")?.is_some() {
            let sums =
                match parse_sums(&text(&store.load("package/SHA256SUMS", Some(SUMS_LIMIT))?)?) {
                    Ok(sums) => sums,
                    Err(stop) if stop.code == "E_PACKAGE" => Vec::new(),
                    Err(stop) => return Err(stop),
                };
            for (version, _) in sums {
                let mut whole = true;
                for file in PACKAGE_FILES {
                    if store.open(&format!("package/{version}/{file}"))?.is_none() {
                        whole = false;
                    }
                }
                if whole {
                    versions.push(version);
                }
            }
        }
        let mut key_files = Vec::new();
        for name in PUBLIC {
            if store.open(&format!("keys/public/{name}"))?.is_some() {
                key_files.push(name.to_owned());
            }
        }
        for (name, _) in OPTIONAL {
            if store.open(&format!("keys/stage/{name}"))?.is_some() {
                key_files.push(name.to_owned());
            }
        }
        let tool = if store.open("helper/reboot_arg")?.is_some() {
            Some(store.load("helper/reboot_arg", Some(65536))?)
        } else {
            None
        };
        let helper =
            if let Some(tool) = tool.filter(|tool| self.plan.reboot_tools.contains(&sha(tool))) {
                helper_lines(&tool)
            } else {
                Vec::new()
            };
        let mut uboots = Vec::new();
        for role in UBOOTS {
            if store.open(&format!("package/{role}"))?.is_some() {
                uboots.push(role.to_owned());
            }
        }
        self.present = Present {
            flasher: store.open("flasher.itb")?.is_some(),
            versions,
            approved: store.open("package/approved")?.is_some(),
            uboots,
            key_files,
            helper,
        };
        Ok(())
    }

    fn dispatch(&mut self, action: Action) -> Outcome<Option<String>> {
        self.keep_bar();
        let named = match &action {
            Action::Step { at, .. }
            | Action::Keys { at, .. }
            | Action::Back { at }
            | Action::Decline { at, .. }
            | Action::Rollback { at, .. } => Some(at.clone()),
            _ => None,
        };
        if named.is_some_and(|at| at != self.at()) {
            return Err(Stop::new(
                "E_STATE",
                "This page was out of date. Look at the present step and try again.",
            ));
        }
        match action {
            Action::Link { link } => {
                match link {
                    LinkKind::None => {
                        return Err(Stop::new("E_ARGS", "Choose how the Echo is connected."));
                    }
                    kind => self.connect(kind)?,
                }
                Ok(None)
            }
            Action::Unlink => {
                self.unlink();
                Ok(None)
            }
            Action::Boot => {
                self.boot_flasher()?;
                Ok(None)
            }
            Action::Step { input, .. } => {
                self.run_step(&input)?;
                Ok(None)
            }
            Action::Keys { mode, phrase, .. } => {
                self.make_keys(mode, phrase.as_deref())?;
                Ok(None)
            }
            Action::Back { .. } => {
                if !self.can_go_back() {
                    return Err(Stop::new(
                        "E_STATE",
                        "The release cannot be changed after the flash was opened.",
                    ));
                }
                self.journal.position = self.step_at("package");
                self.journal.started = false;
                self.persist()?;
                Ok(None)
            }
            Action::Rollback { input, .. } => {
                self.run_rollback(&input)?;
                Ok(None)
            }
            Action::Reveal => {
                if self.journal.provision != Provision::Done {
                    return Err(Stop::new("E_STATE", "The key is not on the Echo yet."));
                }
                let data = self.store.load("keys/stage/api.key", Some(256))?;
                Ok(Some(read_api_key(&data)?.1))
            }
            Action::Decline { phrase, .. } => {
                self.decline(&phrase)?;
                Ok(None)
            }
            Action::Demo { .. } => Err(Stop::new(
                "E_STATE",
                "Only the demo can do this. Start the program with --demo.",
            )),
            Action::Simple { .. } | Action::Language { .. } => Err(Stop::new(
                "E_STATE",
                "This belongs to the simple installation.",
            )),
        }
    }

    fn target(&self, role: &str) -> Outcome<(String, u64)> {
        let plan = &self.plan;
        let cap = |name: &str| plan.capacity(name).map(|size| size as u64);
        match role {
            "flasher" => return Ok(("flasher.itb".to_owned(), plan.limits.max_fit as u64)),
            _ if UBOOTS.contains(&role) => {
                return Ok((format!("package/{role}"), cap("uboot_a")?));
            }
            "approved" => return Ok(("package/approved".to_owned(), APPROVED_LIMIT)),
            "package/SHA256SUMS" => return Ok((role.to_owned(), SUMS_LIMIT)),
            _ => {}
        }
        let parts: Vec<&str> = role.split('/').collect();
        match parts.as_slice() {
            ["package", version, file]
                if !version.is_empty()
                    && !file.is_empty()
                    && version_ok(version)
                    && PACKAGE_FILES.contains(file) =>
            {
                Ok((role.to_owned(), cap("system_a")?))
            }
            ["public", name] if PUBLIC.contains(name) => Ok((format!("keys/{role}"), 256)),
            ["stage", name] if OPTIONAL.iter().any(|(own, _)| own == name) => {
                let limit = OPTIONAL
                    .iter()
                    .find(|(own, _)| own == name)
                    .map_or(0, |(_, limit)| *limit);
                Ok((format!("keys/{role}"), limit))
            }
            _ => Err(Stop::new("E_ARGS", "This file has no place in a session.")),
        }
    }

    fn put_file(&mut self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
        let (path, limit) = self.target(role)?;
        if size > limit || size == 0 {
            return Err(Stop::new(
                "E_SIZE",
                format!("{role} has an unexpected size."),
            ));
        }
        if role != "flasher"
            && (self.journal.mode != Mode::Forward || self.journal.position > self.step_at("keys"))
        {
            return Err(Stop::new(
                "E_STATE",
                "Files cannot be changed any more at this point.",
            ));
        }
        if role.starts_with("package/") && self.journal.position > self.step_at("package") {
            return Err(Stop::new(
                "E_STATE",
                "Go back to the release step to change the release.",
            ));
        }
        let mut early = Vec::new();
        if path == SETTINGS || role == "flasher" {
            early.resize(size as usize, 0);
            read_body(role, body, &mut early)?;
        }
        if path == SETTINGS {
            check_settings(&early)?;
        }
        if role == "flasher" && !self.plan.flasher_fits.contains(&sha(&early)) {
            return Err(Stop::new(
                "E_PACKAGE",
                "This is not a flasher image that this version knows. The session keeps the image it has.",
            ));
        }
        let mut early = early.as_slice();
        let body: &mut dyn Read = if early.is_empty() { body } else { &mut early };
        let mut writer = self.store.create(&path)?;
        let chunk = self.plan.limits.nand_chunk as u64;
        let mut buffer = vec![0u8; chunk.min(size) as usize];
        let mut at = 0u64;
        while at < size {
            let take = chunk.min(size - at) as usize;
            read_body(role, body, &mut buffer[..take])?;
            writer.write(&buffer[..take])?;
            at += take as u64;
            self.ui.working("Reading a file", at, size, false);
        }
        writer.close()?;
        self.refresh()
    }

    fn connect(&mut self, kind: LinkKind) -> Outcome<()> {
        self.unlink();
        if kind == LinkKind::Fastboot {
            let pipe = self.hardware.usb()?;
            let mut device = Fastboot::new(pipe, self.plan.clone());
            let info = device.gate()?;
            self.ui
                .note(&format!("U-Boot answers: {}, {}", info.product, info.build));
            self.link = Link::Fastboot(Box::new(device));
            return Ok(());
        }
        let port = self.hardware.serial()?;
        let mut device = Od1::new(port, self.plan.clone(), self.tuning.clone());
        let hello = device.start()?;
        self.ui.note(&format!(
            "The flasher answers, {} MB of memory are free",
            hello.memory / 1024
        ));
        self.link = Link::Serial(Box::new(device));
        if hello.rolling.is_some()
            && self.journal.mode == Mode::Forward
            && let Err(stop) = self.take_over()
        {
            self.link = Link::None;
            return Err(stop);
        }
        Ok(())
    }

    fn take_over(&mut self) -> Outcome<()> {
        let now = self.settle()?;
        if !self.journal.attached || !now.attached {
            return Err(Stop::new(
                "E_DEVICE",
                "A rollback of another session is running on this Echo.",
            ));
        }
        self.same_unit(&now)?;
        self.journal.mode = Mode::Rollback;
        self.journal.rollback = Some(Back::Write);
        self.journal.started = true;
        self.persist()
    }

    fn unlink(&mut self) {
        self.link = Link::None;
        self.open_boot = None;
        self.unit = None;
    }

    fn boot_flasher(&mut self) -> Outcome<()> {
        self.link.fastboot()?;
        let Some(image) = self.store.open("flasher.itb")? else {
            return Err(Stop::new("E_FILE", "Choose the flasher image first."));
        };
        let size = image.size();
        let ui = &mut self.ui;
        self.link.fastboot()?.boot(&*image, &mut |done| {
            ui.working(
                "Loading the flasher into the memory of the Echo",
                done,
                size,
                false,
            )
        })?;
        self.ui.note("The flasher was loaded and started");
        self.unlink();
        Ok(())
    }

    fn advance(&mut self, verified: Option<&str>) -> Outcome<()> {
        if let Some(line) = verified {
            self.journal.verified.push(line.to_owned());
        }
        let title = self.step().title.clone();
        self.ui.note(&format!("Done: {title}"));
        self.journal.position = (self.journal.position + 1).min(self.plan.forward.len() - 1);
        self.journal.started = false;
        self.persist()?;
        self.changed();
        Ok(())
    }

    fn run_step(&mut self, input: &StepInput) -> Outcome<()> {
        if self.journal.mode != Mode::Forward {
            return Err(Stop::new(
                "E_STATE",
                "The way back has begun, so the installation cannot go on.",
            ));
        }
        if self.journal.barred {
            return Err(self.refusal(COPY_B));
        }
        loop {
            let step = self.step().clone();
            self.ui.working(&step.title, 0, 0, false);
            match step.kind {
                StepKind::Confirm => {
                    let all = step
                        .confirm
                        .as_ref()
                        .is_none_or(|items| items.iter().all(|item| input.confirm.contains(item)));
                    if !all {
                        return Err(Stop::new(
                            "E_CONFIRM",
                            "Every point of the list must be true before you go on.",
                        ));
                    }
                    return self.advance(None);
                }
                StepKind::Report => return self.report(&step, input),
                StepKind::Backup => return self.backup(),
                StepKind::Extract => return self.extract(),
                StepKind::Copy => return self.copy(input),
                StepKind::Package => return self.choose_package(input),
                StepKind::Keys => return self.finish_keys(input),
                StepKind::Dryrun => return self.dry_run(),
                StepKind::Finish => return Ok(()),
                StepKind::Attach => {
                    self.open_flash(input)?;
                    self.advance(Some("Flash content equal to the plan"))?;
                }
                StepKind::Presave => self.presave(input)?,
                StepKind::Provision => {
                    if !self.provision(input)? {
                        continue;
                    }
                }
                StepKind::Write => self.write(&step)?,
                StepKind::WritePair => self.write_pair(true)?,
                StepKind::VerifyPair => self.write_pair(false)?,
                StepKind::Leave => return self.leave(input),
            }
            let next = self.step();
            if !DEVICE_KINDS.contains(&next.kind) || next.handles_uboot() {
                return Ok(());
            }
        }
    }

    fn judge(&self, cold: bool, expect: &Expect, input: &StepInput) -> Outcome<Report> {
        let journal = &self.journal;
        if cold && !input.cut {
            return Err(Stop::new(
                "E_CONFIRM",
                "Confirm that the power was off for ten seconds.",
            ));
        }
        let report = parse_report(input.report.as_deref().unwrap_or(""), &journal.nonce)?;
        let fit = |name: &str| journal.files.get(name).and_then(|file| file.fit.as_deref());
        let boots: Vec<String> = journal
            .reports
            .iter()
            .map(|entry| entry.boot.clone())
            .collect();
        judge_report(
            &report,
            expect,
            &Known {
                seq: journal.seq,
                old_a: fit("old/boot_a"),
                new_a: fit("new/boot_a"),
                new_b: fit("new/boot_b"),
                boots: &boots,
                mac: journal.reports.first().map(|entry| entry.mac.as_str()),
                pair: self
                    .halves()
                    .map(|pair| (pair.a.id.as_str(), pair.b.id.as_str())),
            },
        )?;
        Ok(report)
    }

    fn report(&mut self, step: &Step, input: &StepInput) -> Outcome<()> {
        let expect = step
            .expect
            .as_ref()
            .ok_or_else(|| plain("this step has no expectation"))?;
        let report = match self.judge(step.cold, expect, input) {
            Err(stop) if stop.code == "E_COPY_B" => {
                return Err(self.bar(&stop.text));
            }
            other => other?,
        };
        if step.id == "baseline" && report.uboot.is_some() {
            self.stamped = Some(Stamped::Reported("reported"));
            self.ui
                .note("This Echo already starts with a stamped OpenDot U-Boot");
        }
        self.journal.reports.push(ReportEntry {
            step: step.id.clone(),
            boot: report.boot,
            slot: report.slot,
            seq: report.seq,
            fit: report.fit,
            mac: report.mac,
        });
        self.advance(Some(&format!("Report accepted: {}", step.title)))
    }

    fn bar(&mut self, text: &str) -> Stop {
        self.journal.barred = true;
        self.saved.barred = true;
        self.bar_kept = false;
        self.keep_bar();
        self.refusal(text)
    }

    fn keep_bar(&mut self) {
        if self.bar_kept {
            return;
        }
        match self.persist() {
            Ok(()) => self.bar_kept = true,
            Err(stop) => self
                .ui
                .note(&format!("The refusal could not be saved: {}", stop.text)),
        }
    }

    fn refusal(&self, text: &str) -> Stop {
        if self.bar_kept {
            return Stop::new("E_COPY_B", text);
        }
        Stop::new("E_COPY_B", format!("{text} {NOT_KEPT}"))
    }

    fn hello(&mut self) -> Outcome<Hello> {
        self.link.serial()?.hello()
    }

    fn settle(&mut self) -> Outcome<Hello> {
        let ui = &mut self.ui;
        let outcome = self
            .link
            .serial()?
            .drain(&mut |line| ui.working(&shown(line), 0, 0, true))?;
        if let Some(outcome) = outcome {
            for line in &outcome.lines {
                self.ui.note(line);
            }
        }
        self.hello()
    }

    fn flash(&mut self, args: &[String], label: &str, danger: bool) -> Outcome<JobResult> {
        self.ui.working(label, 0, 0, danger);
        let ui = &mut self.ui;
        let outcome = self
            .link
            .serial()?
            .flash(args, &mut |line| ui.working(&shown(line), 0, 0, danger))?;
        for line in &outcome.lines {
            self.ui.note(line);
        }
        Ok(outcome)
    }

    fn must(
        &mut self,
        args: &[String],
        label: &str,
        wanted: &[String],
        danger: bool,
    ) -> Outcome<JobResult> {
        passed(self.flash(args, label, danger)?, wanted)
    }

    fn confirm_unit(&mut self, label: &str, danger: bool) -> Outcome<JobResult> {
        let Some(unit) = self.journal.volumes.get("idme_nand").cloned() else {
            return Err(Stop::new(
                "E_STATE",
                "The identity of the Echo was not read from the backup yet.",
            ));
        };
        let outcome = self.flash(&["attach".to_owned(), unit.clone()], label, danger)?;
        if outcome
            .lines
            .iter()
            .any(|line| line.contains("this is another unit"))
        {
            return Err(Stop::new("E_DEVICE", OTHER_ECHO));
        }
        passed(
            outcome,
            &[
                "MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard".to_owned(),
                format!("unit {unit}"),
            ],
        )
    }

    fn first_backup(&mut self) -> Outcome<Option<FirstBackup>> {
        let file = format!("first-{}.tar", hex(&random(4)));
        let path = self.link.serial()?.path(&file);
        let outcome = self.flash(
            &["baseline".to_owned(), path.clone()],
            "Looking for the first backup of the settings on the Echo",
            false,
        )?;
        if outcome.code == Some(1) && outcome.lines.iter().any(|line| line == NO_FIRST_BACKUP) {
            return Ok(None);
        }
        let outcome = passed(outcome, &[])?;
        if let Some((bytes, sha256)) = self.link.serial()?.stat(&file, None)?
            && outcome.lines.contains(&format!(
                "{FLASH_LINE}{FIRST_BACKUP}: SHA-256 {sha256} {path}"
            ))
        {
            return Ok(Some(FirstBackup {
                file,
                bytes,
                sha256,
            }));
        }
        Err(Stop::new(
            "E_FLASH",
            "The first backup of the settings could not be read from the Echo.",
        ))
    }

    fn proof(volume: &str, bytes: u64, sum: &str) -> String {
        format!("VERIFIED {volume} {bytes} bytes {sum}, upd_marker 0, corrupted 0")
    }

    fn holds(&mut self, volume: &str, sum: &str) -> Outcome<bool> {
        let size = self.plan.capacity(volume)?;
        let args = vec![
            "verify".to_owned(),
            volume.to_owned(),
            size.to_string(),
            sum.to_owned(),
        ];
        let outcome = self.flash(&args, &format!("Checking {volume}"), false)?;
        let proof = format!("opendot-flash: {}", Self::proof(volume, size as u64, sum));
        Ok(outcome.code == Some(0) && outcome.lines.contains(&proof))
    }

    fn file(&self, path: &str) -> Outcome<FileEntry> {
        self.journal
            .files
            .get(path)
            .cloned()
            .ok_or_else(|| Stop::new("E_FILE", format!("{path} is missing in this session.")))
    }

    fn keep(
        &mut self,
        path: &str,
        stored: &str,
        room: usize,
        fit: Option<String>,
    ) -> Outcome<FileEntry> {
        let Some(source) = self.store.open(stored)? else {
            return Err(Stop::new(
                "E_DISK",
                format!("{stored} could not be read back."),
            ));
        };
        let digest = digest_source(&*source, room as u64, &mut noop)?;
        let entry = FileEntry {
            path: stored.to_owned(),
            bytes: digest.bytes,
            sha256: digest.sha256,
            full: digest.full,
            fit,
        };
        self.journal.files.insert(path.to_owned(), entry.clone());
        Ok(entry)
    }

    fn backup(&mut self) -> Outcome<()> {
        self.link.serial()?;
        if self.journal.attached {
            return Err(Stop::new(
                "E_STATE",
                "The flash was already opened, so the backup stays as it is.",
            ));
        }
        let hello = self.hello()?;
        if hello.job != "none" || hello.attached {
            return Err(Stop::new(
                "E_DEVICE",
                "Another session has opened the flash of this Echo. Go on with the folder of that session. Restart the Echo only if no write was interrupted.",
            ));
        }
        self.kit_checked = false;
        self.judged = false;
        if self.journal.idme_peb.is_some()
            && let Some(earlier) = read_manifest(&self.store)?
        {
            self.same_flash(&earlier)?;
        }
        let plan = self.plan.clone();
        let store = self.store.clone();
        let od = match &mut self.link {
            Link::Serial(device) => device,
            _ => {
                return Err(Stop::new(
                    "E_LINK",
                    "Connect to the flasher on the Echo first.",
                ));
            }
        };
        let ui = &mut self.ui;
        let journal = &mut self.journal;
        let saved = &mut self.saved;
        run_backup(
            &plan,
            od,
            &store,
            &hello.boot,
            &mut |done, total| ui.working("Reading the whole flash", done, total, false),
            &mut || {
                journal.volumes = BTreeMap::new();
                journal.copy = None;
                journal.revision += 1;
                if let Err(stop) = write_journal(&store, journal) {
                    *journal = saved.clone();
                    return Err(stop);
                }
                *saved = journal.clone();
                Ok(())
            },
        )?;
        self.advance(Some("Backup complete, every part checked"))
    }

    fn fit_digest(&self, path: &str) -> Outcome<String> {
        let image = self.store.load(path, None)?;
        let size = fdt_size(&image)?;
        if size > image.len() {
            return Err(Stop::new("E_PACKAGE", "A boot image is cut off."));
        }
        Ok(sha(&image[..size]))
    }

    fn make_record(&mut self, name: &str, builds: &Builds) -> Outcome<()> {
        let (Some(spec), Some(seq)) = (self.plan.records.get(name), self.journal.seq) else {
            return Err(Stop::new("E_STATE", "The slot record cannot be made yet."));
        };
        let record = plan_record(spec, seq, builds);
        let path = format!("records/{name}");
        let image = record_image(&record, self.plan.leb())?;
        self.store.save(&path, &image)?;
        let room = self.plan.capacity("cache")?;
        self.keep(&path, &path, room, None)?;
        self.journal.records.insert(path, record);
        Ok(())
    }

    fn extract(&mut self) -> Outcome<()> {
        let plan = self.plan.clone();
        let store = self.store.clone();
        let ui = &mut self.ui;
        let manifest = verify_backup(&plan, &store, &mut |done, total| {
            ui.working("Checking the backup on the disk", done, total, false)
        })?;
        let source = ubi_source(&plan, &store, &manifest)?;
        let mut volumes: BTreeMap<String, String> = BTreeMap::new();
        let mut first = First::Unclear;
        let scanned = (|| -> Outcome<()> {
            let ecc = ecc_offsets(&plan, &manifest);
            let map = choose_ubi(&plan, &source)?;
            certain(&plan, &source, &ecc, &map)?;
            check_ubi(&plan, &source, &map, &ecc)?;
            let mut shapes: BTreeMap<String, (Vec<u8>, usize)> = BTreeMap::new();
            for (index, volume) in plan.volumes.iter().enumerate() {
                self.ui.working(
                    &format!("Reading {} from the backup", volume.name),
                    index as u64,
                    plan.volumes.len() as u64,
                    false,
                );
                let mut head: Option<Vec<u8>> = None;
                let done = read_volume(&plan, &source, &map, &volume.name, &mut |data| {
                    if head.is_none() {
                        head = Some(data.to_vec());
                    }
                    Ok(())
                })?;
                volumes.insert(volume.name.clone(), done.sha256);
                shapes.insert(volume.name.clone(), (head.unwrap_or_default(), done.used));
            }
            first = first_copy(shapes.get("misc").map_or(&[], |(head, _)| head));
            for name in &plan.writable {
                let (head, used) = shapes
                    .get(name)
                    .ok_or_else(|| plain(format!("no volume {name}")))?;
                let length = image_length(&plan, name, head, *used)?;
                let path = format!("old/{name}");
                let mut writer = store.create(&path)?;
                let mut left = length;
                read_volume(&plan, &source, &map, name, &mut |data| {
                    if left > 0 {
                        writer.write(&data[..left.min(data.len())])?;
                    }
                    left = left.saturating_sub(data.len());
                    Ok(())
                })?;
                writer.close()?;
                let fit = if name.starts_with("boot_") {
                    Some(self.fit_digest(&path)?)
                } else {
                    None
                };
                let room = plan.capacity(name)?;
                let entry = self.keep(&path, &path, room, fit)?;
                if entry.bytes != length as u64 || volumes.get(name) != Some(&entry.full) {
                    return Err(plain(format!("{name} has data where the kit expects none")));
                }
            }
            self.journal.idme_peb = peb_of(&plan, &map, "idme_nand", 0);
            Ok(())
        })();
        if let Err(stop) = scanned {
            if stop.code != "E_UNEXPECTED" {
                return Err(stop);
            }
            return Err(Stop::new(
                "E_BASELINE",
                format!(
                    "This Echo cannot be brought back with this kit, so nothing is written: {}.",
                    stop.text
                ),
            ));
        }
        let refuse = |message: &str| {
            Stop::new(
                "E_BASELINE",
                format!("{message} Nothing is written to an Echo that this kit cannot bring back."),
            )
        };
        if self.journal.idme_peb.is_none() {
            return Err(refuse("The identity volume is empty."));
        }
        let halves = [
            store.load("old/uboot_a", None)?,
            store.load("old/uboot_b", None)?,
        ];
        self.stamped = None;
        if let Ok((own, _)) = inspect_pair(&plan, &halves[0], &halves[1]) {
            let stop = Stop::new(
                "E_STAMPED",
                format!(
                    "Both U-Boot copies of this Echo already hold the stamped OpenDot build {}, sequence {}. This kit can only bring back the first U-Boot of a new unit, so it writes nothing here. The backup is complete and stays. Update this Echo over Wi-Fi.",
                    own.label, own.sequence
                ),
            );
            self.stamped = Some(Stamped::Pair {
                label: own.label,
                sequence: own.sequence,
            });
            return Err(stop);
        }
        for slot in ["a", "b"] {
            let entry = self.file(&format!("old/uboot_{slot}"))?;
            if !plan.known_uboot.contains(&entry.sha256) {
                return Err(refuse(&format!(
                    "uboot_{slot} is not a U-Boot that this kit knows."
                )));
            }
            let uboot = store.load(&format!("old/uboot_{slot}"), None)?;
            if inspect_single(&plan, &uboot).is_err() {
                return Err(refuse(&format!(
                    "The flasher would not take uboot_{slot} from the backup back."
                )));
            }
            if !boot_fits(&plan, &store.load(&format!("old/boot_{slot}"), None)?)? {
                return Err(refuse(&format!(
                    "The flasher would not take boot_{slot} from the backup back."
                )));
            }
        }
        if first == First::B {
            return Err(Stop::new("E_BL2", BEGINS_WITH_B));
        }
        self.ui.note(if first == First::A {
            "BL2 is set to begin with copy A of U-Boot"
        } else {
            "The backup does not show for certain which copy of U-Boot BL2 begins with. The first cold start with the new U-Boot proves it"
        });
        let Some(found) = read_record(&store.load("old/cache", None)?, plan.leb()) else {
            return Err(refuse(
                "The slot record is missing or its two copies differ.",
            ));
        };
        let build_a = self.file("old/system_a")?.sha256[..16].to_owned();
        let build_b = self.file("old/system_b")?.sha256[..16].to_owned();
        if found.active != Slot::A {
            return Err(refuse(
                "The Echo starts slot B, this kit begins with slot A.",
            ));
        }
        if found.build_a != build_a || (found.flags & 2 != 0 && found.build_b != build_b) {
            return Err(refuse(
                "The slot record names other systems than the slots hold.",
            ));
        }
        if let Some(baseline) = self.journal.reports.first() {
            if baseline.seq != found.seq {
                return Err(refuse(
                    "The report at the start came from another Echo, or the Echo was changed since.",
                ));
            }
            if baseline.fit.is_some() && baseline.fit != self.file("old/boot_a")?.fit {
                return Err(refuse("The report at the start names another boot image."));
            }
        }
        self.journal.seq = Some(found.seq);
        self.journal.records.insert("old/cache".to_owned(), found);
        let builds = Builds {
            old_a: build_a,
            old_b: build_b,
            new_a: String::new(),
            new_b: String::new(),
        };
        for slot in ["a", "b"] {
            self.make_record(&format!("back-{slot}"), &builds)?;
        }
        let unchanged = self.journal.resume.is_some();
        self.journal.volumes = volumes;
        self.journal.first = Some(first);
        self.kit_checked = false;
        if unchanged {
            let resume = self.journal.resume.take().unwrap_or(0);
            if self.journal.copy.is_some() {
                self.journal.position = resume.saturating_sub(1);
            }
        }
        self.advance(Some("Way back prepared from the backup"))
    }

    fn copy(&mut self, input: &StepInput) -> Outcome<()> {
        let store = self.store.clone();
        if input.phrase.as_deref() != Some("ONE COPY") {
            let Some(second) = self.second.clone() else {
                return Err(Stop::new(
                    "E_CONFIRM",
                    "Choose a second folder, or type ONE COPY to go on without one.",
                ));
            };
            self.mirrored = false;
            self.own_folder(&second)?;
            let manifest = verify_backup(&self.plan, &store, &mut |_, _| {})?;
            let mut paths = vec![
                "backup/manifest.json".to_owned(),
                "backup/SHA256SUMS".to_owned(),
            ];
            paths.extend(self.copied(&manifest).into_iter().map(|(path, _, _)| path));
            for (index, path) in paths.iter().enumerate() {
                self.ui.working(
                    "Making the second copy",
                    index as u64,
                    paths.len() as u64,
                    false,
                );
                copy_file(&store, &second, path)?;
                let same = match (store.open(path)?, second.open(path)?) {
                    (Some(a), Some(b)) => plain_digest(&*a)?.sha256 == plain_digest(&*b)?.sha256,
                    _ => false,
                };
                if !same {
                    return Err(Stop::new(
                        "E_DISK",
                        format!("The second copy of {path} is not equal."),
                    ));
                }
            }
            write_journal(&second, &self.journal)?;
            self.journal.copy = Some(CopyState::Done);
            self.mirrored = true;
            return self.advance(Some("Second copy checked"));
        }
        self.mirrored = false;
        self.journal.copy = Some(CopyState::Declined);
        self.advance(None)
    }

    fn choose_package(&mut self, input: &StepInput) -> Outcome<()> {
        let store = self.store.clone();
        let plan = self.plan.clone();
        let version_a = input.version_a.clone().unwrap_or_default();
        let version_b = input.version_b.clone().unwrap_or_default();
        let entered =
            |value: &Option<String>| bare(value.as_deref().unwrap_or_default()).to_lowercase();
        if version_a == version_b {
            return Err(Stop::new(
                "E_PACKAGE",
                "Slot A and slot B need two different builds.",
            ));
        }
        if store.open("package/SHA256SUMS")?.is_none() {
            return Err(Stop::new(
                "E_PACKAGE",
                "Choose the folder of the release first.",
            ));
        }
        let sums = parse_sums(&text(&store.load("package/SHA256SUMS", Some(SUMS_LIMIT))?)?)?;
        let mut check = |version: &str, slot: Slot| {
            let label = format!("Checking {version}");
            let ui = &mut self.ui;
            check_version(&plan, &store, version, &sums, slot, &mut |done| {
                ui.working(&label, done, 0, false)
            })
        };
        let a = check(&version_a, Slot::A)?;
        let b = check(&version_b, Slot::B)?;
        if a.fit.sha256 == b.fit.sha256 || a.system.sha256 == b.system.sha256 {
            return Err(Stop::new(
                "E_PACKAGE",
                "The two builds hold the same image, so a start could not prove which slot ran.",
            ));
        }
        let uboot = check_uboot(
            &plan,
            &store,
            &UbootSums {
                single: entered(&input.uboot_sha),
                a: entered(&input.uboot_sha_a),
                b: entered(&input.uboot_sha_b),
            },
        )?;
        let roles: &[&str] = match &uboot {
            Uboot::Single(_) => &["uboot"],
            Uboot::Pair(_) => &["uboot_a", "uboot_b"],
        };
        self.journal.package = Some(PackageChoice::new(a.clone(), b.clone(), uboot));
        for (slot, build) in [("a", &a), ("b", &b)] {
            let boot = format!("package/{}/{FIT}", build.version);
            let fit = self.fit_digest(&boot)?;
            self.keep(
                &format!("new/boot_{slot}"),
                &boot,
                plan.capacity(&format!("boot_{slot}"))?,
                Some(fit),
            )?;
            self.keep(
                &format!("new/system_{slot}"),
                &format!("package/{}/{SYSTEM}", build.version),
                plan.capacity(&format!("system_{slot}"))?,
                None,
            )?;
        }
        for role in UBOOTS {
            self.journal.files.remove(&format!("new/{role}"));
        }
        for role in roles {
            self.keep(
                &format!("new/{role}"),
                &format!("package/{role}"),
                plan.capacity("uboot_a")?,
                None,
            )?;
        }
        let old = self
            .journal
            .records
            .get("old/cache")
            .cloned()
            .ok_or_else(|| Stop::new("E_STATE", "The slot record cannot be made yet."))?;
        let builds = Builds {
            old_a: old.build_a,
            old_b: old.build_b,
            new_a: self.file("new/system_a")?.sha256[..16].to_owned(),
            new_b: self.file("new/system_b")?.sha256[..16].to_owned(),
        };
        for name in ["first", "b-only", "both"] {
            self.make_record(name, &builds)?;
        }
        self.twice(|second| {
            roles
                .iter()
                .try_for_each(|role| copy_file(&store, second, &format!("package/{role}")))
        });
        self.advance(Some("Release checked"))
    }

    fn make_keys(&mut self, mode: KeyMode, phrase: Option<&str>) -> Outcome<()> {
        let store = self.store.clone();
        if self.journal.position != self.step_at("keys") || self.journal.mode != Mode::Forward {
            return Err(Stop::new("E_STATE", "Keys are made at their own step."));
        }
        if mode == KeyMode::Generate && phrase != Some("NO CONTROLLER") {
            return Err(Stop::new(
                "E_CONFIRM",
                "Type NO CONTROLLER to make every key here.",
            ));
        }
        let was_generated = self
            .journal
            .keys
            .as_ref()
            .is_some_and(|keys| keys.mode == KeyMode::Generate);
        let mut device_pub = None;
        if mode != KeyMode::NoUpdates {
            if store.open("keys/stage/ota/device.seed")?.is_none() {
                store.save("keys/stage/ota/device.seed", &random(32))?;
            }
            let seed = Seed::from_bytes(&store.load("keys/stage/ota/device.seed", Some(32))?)?;
            device_pub = Some(public_hex(&seed));
        }
        if mode == KeyMode::Generate && !was_generated {
            let approver = Seed::generate();
            let controller = Seed::generate();
            let install = Seed::generate();
            let control = Seed::generate();
            store.save("keys/private/approver.pem", pkcs8(&approver).as_bytes())?;
            store.save("keys/private/controller.seed", controller.bytes())?;
            store.save("keys/private/install", ssh_private(&install).as_bytes())?;
            store.save("keys/private/control", ssh_private(&control).as_bytes())?;
            store.save(
                "keys/public/approver.pub",
                format!("{}\n", public_hex(&approver)).as_bytes(),
            )?;
            store.save(
                "keys/public/controller.pub",
                format!("{}\n", public_hex(&controller)).as_bytes(),
            )?;
            store.save("keys/public/install.pub", ssh_public(&install).as_bytes())?;
            store.save("keys/public/control.pub", ssh_public(&control).as_bytes())?;
        }
        if mode != KeyMode::Generate && was_generated {
            for name in PUBLIC {
                store.remove(&format!("keys/public/{name}"))?;
            }
        }
        self.journal.keys = Some(KeysChoice {
            mode,
            device_pub,
            stage: Vec::new(),
        });
        self.persist()?;
        self.refresh()
    }

    fn finish_keys(&mut self, input: &StepInput) -> Outcome<()> {
        let store = self.store.clone();
        let Some(mut keys) = self.journal.keys.clone() else {
            return Err(Stop::new("E_KEYS", "Choose first how the keys are made."));
        };
        let Some(package) = self.journal.package.clone() else {
            return Err(Stop::new("E_STATE", "Choose a release first."));
        };
        let mac = normal_mac(input.mac.as_deref().unwrap_or(""))?;
        if Some(&mac_hash(&self.journal.nonce, &mac))
            != self.journal.reports.first().map(|entry| &entry.mac)
        {
            return Err(Stop::new(
                "E_KEYS",
                "This is not the Wi-Fi address of the Echo that gave the report at the start.",
            ));
        }
        let name = bare(input.name.as_deref().unwrap_or("")).to_owned();
        if name.is_empty() {
            store.remove("keys/stage/name")?;
        } else {
            check_name(&name)?;
            store.save("keys/stage/name", format!("{name}\n").as_bytes())?;
        }
        let approver = if keys.mode == KeyMode::NoUpdates {
            check_hex_key(
                format!("{}\n", bare(input.approver.as_deref().unwrap_or(""))).as_bytes(),
                "The approver key",
            )?
        } else {
            let mut files: Vec<Vec<u8>> = Vec::new();
            for file in PUBLIC {
                if store.open(&format!("keys/public/{file}"))?.is_none() {
                    return Err(Stop::new("E_KEYS", format!("{file} is missing.")));
                }
                files.push(store.load(&format!("keys/public/{file}"), Some(256))?);
            }
            let seed = store.load("keys/stage/ota/device.seed", Some(32))?;
            let damaged = || {
                Stop::new(
                    "E_KEYS",
                    "The saved key of the Echo is damaged. Make the keys again.",
                )
            };
            if seed.len() != 32 || seed.iter().all(|byte| *byte == seed[0]) {
                return Err(damaged());
            }
            let device_pub = public_hex(&Seed::from_bytes(&seed)?);
            if keys.device_pub.as_deref() != Some(device_pub.as_str()) {
                return Err(damaged());
            }
            let found = check_enrolment(
                &EnrolmentFiles {
                    approver: &files[0],
                    controller: &files[1],
                    install: &files[2],
                    control: &files[3],
                },
                &device_pub,
            )?;
            for (file, data) in PUBLIC.iter().zip(&files) {
                store.save(&format!("keys/stage/ota/{file}"), data)?;
            }
            found
        };
        if store.open("package/approved")?.is_none() {
            return Err(Stop::new(
                "E_PACKAGE",
                "The signed list of approved builds is missing.",
            ));
        }
        let list = open_approved(
            &store.load("package/approved", Some(APPROVED_LIMIT))?,
            &approver,
        )?;
        check_approved(&list, &[package.a.clone(), package.b.clone()])?;
        let same = match store.open("keys/stage/api.key")? {
            Some(_) => read_api_key(&store.load("keys/stage/api.key", Some(256))?)?.0 == mac,
            None => false,
        };
        if !same {
            store.save("keys/stage/api.key", &api_key_file(&mac, &noise_key()?))?;
        }
        keys.stage = Vec::new();
        let mut names: Vec<String> = ["api.key", "ha-ca.pem", "name", "satellite.args"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        if keys.mode != KeyMode::NoUpdates {
            names.extend(OTA.iter().map(|file| format!("ota/{file}")));
        }
        for file in names {
            let Some(source) = store.open(&format!("keys/stage/{file}"))? else {
                continue;
            };
            if file == "satellite.args" {
                check_settings(&store.load(SETTINGS, Some(4096))?)?;
            }
            let digest = plain_digest(&*source)?;
            keys.stage.push(StageFile {
                name: file,
                bytes: digest.bytes,
                sha256: digest.sha256,
            });
        }
        self.journal.keys = Some(keys);
        self.advance(Some("Keys ready"))
    }

    fn check_kit(&mut self) -> Outcome<Manifest> {
        let store = self.store.clone();
        let plan = self.plan.clone();
        let ui = &mut self.ui;
        let manifest = verify_backup(&plan, &store, &mut |done, total| {
            ui.working("Checking the backup on the disk", done, total, false)
        })?;
        let mut paths: Vec<String> = plan
            .writable
            .iter()
            .map(|name| format!("old/{name}"))
            .collect();
        paths.push("records/back-a".to_owned());
        paths.push("records/back-b".to_owned());
        for path in paths {
            let entry = self.file(&path)?;
            let sound = match store.open(&entry.path)? {
                Some(source) => plain_digest(&*source)?.sha256 == entry.sha256,
                None => false,
            };
            if !sound {
                return Err(Stop::new(
                    "E_BACKUP",
                    format!(
                        "{path} is missing or damaged. Nothing is written without a whole way back."
                    ),
                ));
            }
        }
        if let Some(saved) = self
            .journal
            .presave
            .clone()
            .filter(|_| self.journal.provision != Provision::No)
        {
            let sound = match store.open("presave/opendot.tar")? {
                Some(source) => plain_digest(&*source)?.sha256 == saved.sha256,
                None => false,
            };
            if !sound {
                return Err(Stop::new(
                    "E_BACKUP",
                    "The saved settings of the Echo are missing or damaged. Nothing is written without a whole way back.",
                ));
            }
        }
        Ok(manifest)
    }

    fn accept_kit(&mut self, manifest: &Manifest) -> Outcome<()> {
        self.preference(manifest)?;
        self.kit_checked = true;
        Ok(())
    }

    fn preference(&mut self, manifest: &Manifest) -> Outcome<()> {
        if self.journal.mode != Mode::Forward || self.journal.volumes.is_empty() {
            return Ok(());
        }
        if self.journal.first.is_none() {
            let plan = self.plan.clone();
            let store = self.store.clone();
            let source = ubi_source(&plan, &store, manifest)?;
            let map = scan_ubi(&plan, &source, &ecc_offsets(&plan, manifest))?;
            let mut head: Option<Vec<u8>> = None;
            read_volume(&plan, &source, &map, "misc", &mut |data| {
                head.get_or_insert_with(|| data.to_vec());
                Ok(())
            })?;
            self.journal.first = Some(first_copy(&head.unwrap_or_default()));
            self.persist()?;
        }
        if self.journal.first != Some(First::B) {
            return Ok(());
        }
        if !self.journal.attached {
            return Err(Stop::new("E_BL2", BEGINS_WITH_B));
        }
        Err(self.bar(
            "The backup shows that this Echo begins with copy B of U-Boot. An earlier version of this program did not look at that. The installation cannot go on from here. Use the way back.",
        ))
    }

    fn same_unit(&mut self, hello: &Hello) -> Outcome<()> {
        if self.unit.as_deref() == Some(hello.boot.as_str()) {
            return Ok(());
        }
        let sum = self
            .journal
            .volumes
            .get("idme_nand")
            .cloned()
            .unwrap_or_default();
        if !self.holds("idme_nand", &sum)? {
            return Err(Stop::new("E_DEVICE", OTHER_ECHO));
        }
        self.unit = Some(hello.boot.clone());
        Ok(())
    }

    fn same_flash(&mut self, manifest: &Manifest) -> Outcome<()> {
        let plan = self.plan.clone();
        let store = self.store.clone();
        let peb = self
            .journal
            .idme_peb
            .ok_or_else(|| plain("the identity volume is not known"))?;
        let od = self.link.serial()?;
        if identity_check(&plan, od, &store, manifest, peb as u32)? == IdmeCheck::Different {
            return Err(Stop::new("E_DEVICE", OTHER_ECHO));
        }
        Ok(())
    }

    fn verdict(&self, manifest: &Manifest) -> Outcome<()> {
        let source = ubi_source(&self.plan, &self.store, manifest)?;
        let map = choose_ubi(&self.plan, &source)?;
        let ecc = ecc_offsets(&self.plan, manifest);
        certain(&self.plan, &source, &ecc, &map)
    }

    fn set_aside(&mut self, stop: Stop, hello: Option<&Hello>) -> Outcome<Stop> {
        if stop.code != "E_UNCERTAIN" {
            return Ok(stop);
        }
        let closed = match hello {
            None => false,
            Some(hello) if !hello.attached => true,
            Some(hello) => match self.same_unit(hello) {
                Ok(()) => {
                    self.must(&words(&["detach"]), "Closing the flash", &[], true)?;
                    true
                }
                Err(stop) if is_link(&stop) => return Err(stop),
                Err(_) => false,
            },
        };
        self.journal.mode = Mode::Forward;
        self.journal.rollback = None;
        if closed {
            self.journal.attached = false;
            self.journal.barred = false;
        }
        self.persist()?;
        Ok(stop)
    }

    fn nothing_begun(&self) -> bool {
        let journal = &self.journal;
        self.step().all
            && !journal.started
            && !journal
                .verified
                .iter()
                .any(|line| line.starts_with("Way back: "))
    }

    fn judge_way_back(&mut self, hello: Option<&Hello>) -> Outcome<()> {
        let rolling = hello.is_some_and(|hello| hello.rolling.is_some());
        if self.judged || rolling || !self.nothing_begun() {
            return Ok(());
        }
        let manifest = self.check_kit()?;
        if let Err(stop) = self.verdict(&manifest) {
            return Err(self.set_aside(stop, hello)?);
        }
        self.judged = true;
        Ok(())
    }

    fn attach(&mut self, hello: &Hello, input: &StepInput) -> Outcome<JobResult> {
        let manifest = self.check_kit()?;
        let untouched =
            self.journal.mode == Mode::Forward && (!self.journal.attached || self.step().all);
        let verdict = if untouched {
            self.verdict(&manifest)
        } else {
            Ok(())
        };
        if verdict.is_ok() {
            self.accept_kit(&manifest)?;
        }
        if untouched {
            let stale = manifest.parts.iter().any(|part| part.boot != hello.boot);
            if stale || self.journal.volumes.is_empty() {
                self.journal.attached = false;
                self.journal.resume = Some(self.journal.position);
                self.journal.position = self.step_at("backup");
                self.persist()?;
                return Err(Stop::new(
                    "E_AGAIN",
                    "The flasher was restarted since the backup, so the flash is compared with the backup once more. Your files stay.",
                ));
            }
        }
        if let Err(stop) = verdict {
            return Err(self.set_aside(stop, Some(hello))?);
        }
        self.same_flash(&manifest)?;
        if !self.journal.attached {
            self.journal.attached = true;
            self.persist()?;
        }
        if untouched {
            self.paired(input)?;
        }
        let status = self.confirm_unit("Opening the flash", true)?;
        if let Err(stop) = self.same_unit(hello) {
            if !is_link(&stop) {
                self.must(&words(&["detach"]), "Closing the flash", &[], true)?;
            }
            return Err(stop);
        }
        Ok(status)
    }

    fn reopen(&mut self, hello: &Hello, input: &StepInput) -> Outcome<JobResult> {
        if !hello.attached {
            return self.attach(hello, input);
        }
        let untouched = self.journal.mode == Mode::Forward && self.step().all;
        let manifest = if untouched || !self.kit_checked {
            Some(self.check_kit()?)
        } else {
            None
        };
        if untouched
            && let Some(manifest) = &manifest
            && let Err(stop) = self.verdict(manifest)
        {
            return Err(self.set_aside(stop, Some(hello))?);
        }
        self.same_unit(hello)?;
        if let Some(manifest) = &manifest {
            self.accept_kit(manifest)?;
        }
        self.confirm_unit("Checking the flash", false)
    }

    fn open_flash(&mut self, input: &StepInput) -> Outcome<()> {
        let step = self.step().clone();
        self.paired(input)?;
        self.follow();
        let hello = self.settle()?;
        if hello.rolling.is_some() {
            return Err(Stop::new(
                "E_STATE",
                "A rollback is in progress on the Echo.",
            ));
        }
        if hello.attached && !self.journal.attached {
            return Err(Stop::new(
                "E_DEVICE",
                "Another session has opened the flash of this Echo. Go on with the folder of that session. Restart the Echo only if no write was interrupted.",
            ));
        }
        let status = self.reopen(&hello, input)?;
        let plan = self.plan.clone();
        let expected = plan.expected_at(self.journal.position, self.halves().is_some());
        let mut torn: Vec<String> = Vec::new();
        if self.journal.started {
            torn.extend(step.writes().into_iter().map(str::to_owned));
        }
        let emptied: Vec<String> = torn
            .iter()
            .filter(|name| name.starts_with("system_"))
            .map(|name| name.replacen("system_", "boot_", 1))
            .collect();
        for volume in &plan.volumes {
            if torn.contains(&volume.name) || emptied.contains(&volume.name) {
                continue;
            }
            let line = format!(
                "opendot-flash: volume {} {} upd_marker 0 corrupted 0",
                volume.id, volume.name
            );
            if !status.lines.contains(&line) {
                return Err(Stop::new(
                    "E_FLASHSTATE",
                    format!(
                        "An update of {} was interrupted, which this step does not expect. Use the way back.",
                        volume.name
                    ),
                ));
            }
        }
        let cache = status
            .lines
            .iter()
            .find(|line| line.starts_with("opendot-flash: cache: "))
            .cloned()
            .unwrap_or_default();
        let known = expected.records.iter().any(|path| {
            let Some(record) = self.journal.records.get(path) else {
                return false;
            };
            let bootable = format!(
                "{}{}",
                if record.flags & 1 != 0 { "a" } else { "" },
                if record.flags & 2 != 0 { "b" } else { "" }
            );
            cache.starts_with(&format!(
                "opendot-flash: cache: sequence {}, active {}, bootable {bootable}, ",
                record.seq,
                record.active.letter()
            )) && cache.ends_with(&format!(" builds {} {}", record.build_a, record.build_b))
        });
        if !known && !(torn.iter().any(|name| name == "cache") && cache.contains("no valid record"))
        {
            return Err(Stop::new(
                "E_FLASHSTATE",
                "The slot record on the Echo is not the one of this step. Use the way back.",
            ));
        }
        let mut sums: Vec<(String, String)> = Vec::new();
        if step.all {
            sums.extend(self.journal.volumes.clone());
        } else {
            for (name, path) in &expected.volumes {
                sums.push((name.clone(), self.file(path)?.full));
            }
        }
        for (name, sum) in sums {
            if !self.holds(&name, &sum)? {
                return Err(Stop::new(
                    "E_FLASHSTATE",
                    format!("{name} does not hold what this step expects. Use the way back."),
                ));
            }
        }
        self.open_boot = Some(hello.boot);
        Ok(())
    }

    fn ready(&mut self, input: &StepInput) -> Outcome<()> {
        let hello = self.settle()?;
        if !hello.attached || Some(&hello.boot) != self.open_boot.as_ref() {
            self.open_flash(input)?;
        }
        Ok(())
    }

    fn presave(&mut self, input: &StepInput) -> Outcome<()> {
        let store = self.store.clone();
        let plan = self.plan.clone();
        self.paired(input)?;
        self.ready(input)?;
        let tool = self.link.serial()?.helper()?;
        if !plan.reboot_tools.contains(&sha(&tool)) {
            return Err(Stop::new(
                "E_TOOL",
                "The flasher holds another restart helper than this program knows.",
            ));
        }
        store.save("helper/reboot_arg", &tool)?;
        let known = self.journal.presave.is_some() || store.open("presave/opendot.tar")?.is_some();
        let read = self.link.serial()?.presave()?;
        match &read.mac {
            None => self.ui.note(
                "The flash names no Wi-Fi address, so only the identity data proved which Echo this is",
            ),
            Some(mac) => {
                let hash = mac_hash(&self.journal.nonce, &normal_mac(mac)?);
                if Some(&hash) != self.journal.reports.first().map(|entry| &entry.mac) {
                    return Err(Stop::new(
                        "E_DEVICE",
                        "The Wi-Fi address on the flash is not the one of the report. No volume was changed.",
                    ));
                }
            }
        }
        if read.ota
            && self
                .journal
                .keys
                .as_ref()
                .is_some_and(|keys| keys.mode == KeyMode::NoUpdates)
        {
            return Err(Stop::new(
                "E_KEYS",
                "This Echo already takes updates over Wi-Fi. Its keys would not fit any more. Go back to the old software, then start a new session and choose the way with update keys.",
            ));
        }
        let first = self.first_backup()?;
        if first.is_some() {
            self.ui.note(EARLIER);
        }
        if !known || (self.journal.provision == Provision::No && self.journal.presave.is_some()) {
            let (file, size, sum) = match &first {
                Some(first) => (first.file.as_str(), first.bytes, &first.sha256),
                None => ("presave.tar", read.size, &read.sha256),
            };
            let data = self.link.serial()?.get(file, size, sum, &mut noop)?;
            store.save("presave/opendot.tar", &data)?;
        } else if self.journal.presave.is_none() {
            self.journal.provision = Provision::Started;
        }
        self.link.serial()?.remove("presave.tar")?;
        if let Some(first) = &first {
            self.link.serial()?.remove(&first.file)?;
        }
        let entry = self.keep("presave/opendot.tar", "presave/opendot.tar", 0, None)?;
        self.twice(|second| copy_file(&store, second, "presave/opendot.tar"));
        self.journal.presave = Some(Presaved {
            bytes: entry.bytes,
            sha256: entry.sha256,
            boot: self.open_boot.clone().unwrap_or_default(),
            ota: read.ota,
        });
        self.refresh()?;
        self.advance(Some("Present settings saved"))
    }

    fn provision(&mut self, input: &StepInput) -> Outcome<bool> {
        let store = self.store.clone();
        self.paired(input)?;
        self.ready(input)?;
        if self.journal.provision == Provision::No
            && self
                .journal
                .presave
                .as_ref()
                .map(|saved| saved.boot.as_str())
                != self.open_boot.as_deref()
        {
            self.journal.position = self.step_at("presave");
            self.persist()?;
            return Ok(false);
        }
        let stage = self
            .journal
            .keys
            .as_ref()
            .map(|keys| keys.stage.clone())
            .unwrap_or_default();
        if !stage.iter().any(|file| file.name == "api.key") {
            return Err(Stop::new("E_KEYS", "The keys are not ready."));
        }
        self.link.serial()?.remove("stage")?;
        for file in &stage {
            let Some(source) = store.open(&format!("keys/stage/{}", file.name))? else {
                return Err(Stop::new(
                    "E_KEYS",
                    format!("{} was changed since the key step.", file.name),
                ));
            };
            let sum =
                self.link
                    .serial()?
                    .put(&format!("stage/{}", file.name), &*source, &mut noop)?;
            if sum != file.sha256 {
                return Err(Stop::new(
                    "E_KEYS",
                    format!("{} was changed since the key step.", file.name),
                ));
            }
        }
        if self.journal.provision != Provision::Started || !self.journal.started {
            self.journal.provision = Provision::Started;
            self.journal.started = true;
            self.persist()?;
        }
        self.paired(input)?;
        let tar = format!("saved-{}.tar", hex(&random(4)));
        let od = self.link.serial()?;
        let args = vec!["provision".to_owned(), od.path("stage"), od.path(&tar)];
        let mut wanted: Vec<String> = stage
            .iter()
            .map(|file| format!("VERIFIED userdata/opendot/{}", file.name))
            .collect();
        wanted.push("VERIFIED techo5-linux unchanged".to_owned());
        let outcome = self.must(&args, "Writing the keys", &wanted, true)?;
        let od = self.link.serial()?;
        od.remove("stage")?;
        od.remove(&tar)?;
        let kept = outcome
            .lines
            .iter()
            .filter(|line| line.contains(FIRST_BACKUP))
            .find_map(|line| {
                Some(
                    line.split_once(": SHA-256 ")?
                        .1
                        .split(' ')
                        .next()?
                        .to_owned(),
                )
            });
        if kept
            != self
                .journal
                .presave
                .as_ref()
                .map(|saved| saved.sha256.clone())
        {
            self.ui.note("The Echo keeps another first backup of its settings than this session. The way back uses the one on the Echo");
        }
        self.journal.provision = Provision::Done;
        self.advance(Some("userdata/opendot VERIFIED, techo5-linux unchanged"))?;
        Ok(true)
    }

    fn whole(&self, path: &str) -> Outcome<Vec<u8>> {
        let entry = self.file(path)?;
        let data = self.store.load(&entry.path, None)?;
        if sha(&data) != entry.sha256 {
            return Err(Stop::new(
                "E_FILE",
                format!("{path} was changed on the disk. Nothing was written from it."),
            ));
        }
        Ok(data)
    }

    fn send(&mut self, path: &str, label: &str, name: &str) -> Outcome<(String, FileEntry)> {
        let entry = self.file(path)?;
        let Some(source) = self.store.open(&entry.path)? else {
            return Err(Stop::new(
                "E_FILE",
                format!("{path} is missing in the session folder."),
            ));
        };
        let size = source.size();
        if path.starts_with("old/uboot_") {
            inspect_single(&self.plan, &self.whole(path)?)?;
        }
        let ui = &mut self.ui;
        let od = self.link.serial()?;
        let sum = od.put(name, &*source, &mut |done| {
            ui.working(label, done, size, false)
        })?;
        if sum != entry.sha256 {
            od.remove(name)?;
            return Err(Stop::new(
                "E_FILE",
                format!("{path} was changed on the disk. Nothing was written from it."),
            ));
        }
        Ok((od.path(name), entry))
    }

    fn same_choice(&mut self) -> Outcome<()> {
        let sum = self
            .journal
            .volumes
            .get("misc")
            .cloned()
            .unwrap_or_default();
        if self.holds("misc", &sum)? {
            return Ok(());
        }
        let now = if self.journal.started {
            "An earlier write of U-Boot may be cut off, so keep the power on."
        } else {
            "No U-Boot was written."
        };
        Err(Stop::new(
            "E_FLASHSTATE",
            format!(
                "misc, which tells BL2 the copy of U-Boot to begin with, is not the one of the backup any more. {now} Use the way back."
            ),
        ))
    }

    fn write(&mut self, step: &Step) -> Outcome<()> {
        let volume = step.volume.clone().unwrap_or_default();
        let path = step.file.clone().unwrap_or_default();
        self.ready(&StepInput::default())?;
        let entry = self.file(&path)?;
        if volume.starts_with("uboot_") {
            inspect_single(&self.plan, &self.whole(&path)?)?;
        }
        let done = Self::proof(&volume, entry.bytes, &entry.sha256);
        if !(self.journal.started && self.holds(&volume, &entry.full)?) {
            if volume.starts_with("uboot_") {
                self.same_choice()?;
            }
            let (file, _) = self.send(
                &path,
                &format!("Copying the file for {volume} to the memory of the Echo"),
                "image",
            )?;
            self.journal.started = true;
            self.persist()?;
            let args = vec![
                "write".to_owned(),
                volume.clone(),
                file,
                entry.sha256.clone(),
            ];
            self.must(
                &args,
                &format!("Writing {volume}"),
                std::slice::from_ref(&done),
                true,
            )?;
        }
        self.link.serial()?.remove("image")?;
        self.advance(Some(&done))
    }

    fn write_pair(&mut self, writing: bool) -> Outcome<()> {
        self.ready(&StepInput::default())?;
        let (path_a, path_b) = ("new/uboot_a", "new/uboot_b");
        let (own_a, own_b) = inspect_pair(&self.plan, &self.whole(path_a)?, &self.whole(path_b)?)?;
        if !self
            .halves()
            .is_some_and(|pair| pair.a.id == own_a.id && pair.b.id == own_b.id)
        {
            return Err(Stop::new(
                "E_FILE",
                "The U-Boot files are not the pair of this session.",
            ));
        }
        let label =
            |slot: &str| format!("Copying U-Boot for copy {slot} to the memory of the Echo");
        let (file_a, a) = self.send(path_a, &label("A"), "image-a")?;
        let (file_b, b) = self.send(path_b, &label("B"), "image-b")?;
        let both = format!(
            "VERIFIED PAIR uboot_a {} uboot_b {}, one build for both slots",
            a.sha256, b.sha256
        );
        let mut wanted = Vec::new();
        if writing {
            self.same_choice()?;
            self.journal.started = true;
            self.persist()?;
            wanted.push(Self::proof("uboot_a", a.bytes, &a.sha256));
            wanted.push(Self::proof("uboot_b", b.bytes, &b.sha256));
        }
        wanted.push(both.clone());
        let (command, label) = if writing {
            ("write-pair", "Writing uboot_a and uboot_b")
        } else {
            ("verify-pair", "Checking uboot_a and uboot_b")
        };
        let args = [command.to_owned(), file_a, a.sha256, file_b, b.sha256];
        self.must(&args, label, &wanted, writing)?;
        self.link.serial()?.remove("image-a")?;
        self.link.serial()?.remove("image-b")?;
        self.advance(Some(&both))
    }

    fn leave(&mut self, input: &StepInput) -> Outcome<()> {
        if !input.off {
            self.shutdown()?;
        } else if matches!(self.link, Link::Serial(_)) {
            return Err(Stop::new(
                "E_STATE",
                "The flasher is still connected, so the Echo is not off.",
            ));
        }
        self.advance(None)
    }

    fn shutdown(&mut self) -> Outcome<()> {
        self.link.serial()?;
        let hello = self.settle()?;
        if hello.attached {
            self.same_unit(&hello)?;
            self.must(
                &words(&["detach"]),
                "Closing the flash",
                &["ubi0 is detached; go on with block status for a bench check, or end the session with: reboot -f, then cut the power for 10 s".to_owned()],
                true,
            )?;
        }
        self.link.serial()?.reboot()?;
        self.unlink();
        Ok(())
    }

    fn dry_run(&mut self) -> Outcome<()> {
        let Some(seq) = self
            .journal
            .records
            .get("records/both")
            .map(|record| record.seq)
        else {
            return Err(Stop::new("E_STATE", "The slot record is missing."));
        };
        self.link.fastboot()?;
        let outcome = self.link.fastboot()?.dry_run(seq);
        self.unlink();
        let line = outcome?;
        self.ui.note(&line);
        self.advance(Some("Dry run chose slot B"))
    }

    fn run_rollback(&mut self, input: &StepInput) -> Outcome<()> {
        if self.journal.mode == Mode::Forward {
            if !self.journal.attached {
                return Err(Stop::new(
                    "E_STATE",
                    "Nothing was written yet, so there is nothing to bring back.",
                ));
            }
            if input.phrase.as_deref() != Some("GO BACK") {
                return Err(Stop::new(
                    "E_CONFIRM",
                    "Type GO BACK to bring the old software back.",
                ));
            }
            if self.nothing_begun() {
                let hello = match self.link {
                    Link::Serial(_) => Some(self.settle()?),
                    _ => None,
                };
                self.judge_way_back(hello.as_ref())?;
            }
            self.journal.mode = Mode::Rollback;
            self.journal.rollback = Some(Back::Write);
            return self.persist();
        }
        if self.journal.rollback == Some(Back::Write) {
            self.rollback_writes()?;
            self.journal.rollback = Some(Back::Leave);
            self.journal.started = false;
            self.persist()?;
        }
        if self.journal.rollback == Some(Back::Leave) {
            if !input.off {
                self.shutdown()?;
            } else if matches!(self.link, Link::Serial(_)) {
                return Err(Stop::new(
                    "E_STATE",
                    "The flasher is still connected, so the Echo is not off.",
                ));
            }
            self.journal.rollback = Some(Back::Check);
            return self.persist();
        }
        if self.journal.rollback == Some(Back::Check) {
            if input.phrase.as_deref() == Some("GO BACK") {
                self.journal.rollback = Some(Back::Write);
                return self.persist();
            }
            let expect = Expect {
                slot: Slot::A,
                trial: 0,
                seq: 0,
                reasons: vec!["normal".to_owned()],
                fit: FitKind::OldA,
                fit_required: false,
            };
            let report = self.judge(true, &expect, input)?;
            self.journal.reports.push(ReportEntry {
                step: "rollback".to_owned(),
                boot: report.boot,
                slot: report.slot,
                seq: report.seq,
                fit: report.fit,
                mac: report.mac,
            });
            self.journal.rollback = Some(Back::Done);
            self.persist()?;
        }
        Ok(())
    }

    fn rollback_writes(&mut self) -> Outcome<()> {
        let plan = self.plan.clone();
        self.follow();
        let hello = self.settle()?;
        self.judge_way_back(Some(&hello))?;
        self.reopen(&hello, &StepInput::default())?;
        if !self.journal.started {
            self.journal.started = true;
            self.persist()?;
        }
        let mut next = hello.rolling;
        if next.is_none() {
            next = Some(self.begin_rollback()?);
            self.journal
                .verified
                .retain(|line| !line.starts_with("Way back: "));
            self.persist()?;
        }
        while let Some(step) = next {
            if step == "userdata" && self.journal.provision == Provision::No {
                self.ui
                    .note("The keys were never written, so userdata stays as it is");
                return Ok(());
            }
            let path = if step == "cache saved" {
                "old/cache".to_owned()
            } else if step == "userdata" {
                if self.journal.files.contains_key(FIRST) {
                    FIRST.to_owned()
                } else {
                    "presave/opendot.tar".to_owned()
                }
            } else if let Some(rest) = step.strip_prefix("cache only ") {
                format!("records/back-{rest}")
            } else {
                format!("old/{step}")
            };
            let volume = step.split(' ').next().unwrap_or("").to_owned();
            if volume != "userdata" && !plan.writable.contains(&volume) {
                return Err(Stop::new(
                    "E_STATE",
                    format!("The Echo named an unknown rollback step: {step}"),
                ));
            }
            let first = if step == "userdata" {
                let first = self.first_backup()?;
                if first.is_none() && self.journal.provision != Provision::Done {
                    self.ui.note(
                        "The Echo holds no first backup of its settings, so writing the keys changed nothing",
                    );
                    return Ok(());
                }
                first
            } else {
                None
            };
            if let Some(first) = &first
                && self
                    .journal
                    .presave
                    .as_ref()
                    .is_none_or(|presave| presave.sha256 != first.sha256)
            {
                self.keep_first(first)?;
            }
            let held = first.is_some();
            let (name, bytes, sum) = match first {
                Some(first) => (first.file, first.bytes, first.sha256),
                None => {
                    let label = format!("Copying the old {volume} to the memory of the Echo");
                    let (_, entry) = self.send(&path, &label, "image")?;
                    ("image".to_owned(), entry.bytes, entry.sha256)
                }
            };
            let done = if volume == "userdata" {
                "VERIFIED userdata/opendot restored, techo5-linux unchanged".to_owned()
            } else {
                Self::proof(&volume, bytes, &sum)
            };
            let file = self.link.serial()?.path(&name);
            let args = vec!["rollback".to_owned(), volume.clone(), file, sum];
            let outcome = self.flash(&args, &format!("Bringing back {volume}"), true)?;
            if step == "userdata"
                && !held
                && outcome.code == Some(1)
                && outcome.lines.iter().any(|line| line.starts_with(DIFFERS))
            {
                self.link.serial()?.remove(&name)?;
                self.journal.verified.push(format!("Way back: {LEFT}"));
                return self.persist();
            }
            passed(outcome, std::slice::from_ref(&done))?;
            self.link.serial()?.remove(&name)?;
            self.journal.verified.push(format!("Way back: {done}"));
            self.persist()?;
            next = self.hello()?.rolling;
            if next.as_deref() == Some(step.as_str()) {
                return Err(Stop::new(
                    "E_FLASH",
                    format!("The Echo did not go on after the rollback step {step}."),
                ));
            }
        }
        Ok(())
    }

    fn keep_first(&mut self, first: &FirstBackup) -> Outcome<()> {
        let data = self
            .link
            .serial()?
            .get(&first.file, first.bytes, &first.sha256, &mut noop)?;
        let store = self.store.clone();
        store.save(FIRST, &data)?;
        if self.keep(FIRST, FIRST, 0, None)?.sha256 != first.sha256 {
            return Err(Stop::new(
                "E_DISK",
                format!("{FIRST} was not saved as the Echo sent it."),
            ));
        }
        self.twice(|second| copy_file(&store, second, FIRST));
        self.persist()
    }

    fn begin_rollback(&mut self) -> Outcome<String> {
        self.must(
            &words(&["rollback", "begin"]),
            "Starting the way back",
            &[],
            true,
        )?;
        match self.hello()?.rolling {
            Some(next) if next == "uboot_a" || next == "uboot_b" => Ok(next),
            _ => Err(Stop::new(
                "E_FLASH",
                "The Echo did not begin the way back with U-Boot.",
            )),
        }
    }
}
