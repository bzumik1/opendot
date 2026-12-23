use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bootctl::bl2::{Bl2Record, Phase, READ_LEN, RECORD_AT};
use bootctl::confirm::{Nonce, SIGNATURE_BYTES, VerifyingKey};
use bootctl::identity::BootId;
use bootctl::slot::Slot;
use bootctl::uboot_bundle::{self, Manifest};
use bootctl::uboot_ota::{Guard, Held, Statement, Status};

use crate::boot_ssh::{Endpoint, StageFailure};
use crate::files::is_name;
use crate::link::{Link, LinkError};

pub const DIRECTORY: &str = "uboot";
pub const UNKNOWN: &str = "running_loader_unknown";
const EXTENSION: &str = "bundle";
const OFFERED: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sent {
    pub slot: Slot,
    pub from: BootId,
    pub id: [u8; 32],
}

#[derive(Clone, Debug)]
pub struct Bundle {
    pub name: String,
    pub manifest: Manifest,
    pub signed: Vec<u8>,
    path: PathBuf,
}

fn skip(path: &Path, why: &str) -> String {
    let file = path.file_name().unwrap_or_default().display();
    format!("{DIRECTORY}/{file} is not {why}")
}

pub fn name(label: &str, sequence: u32) -> String {
    format!("{label}-{sequence}")
}

impl Bundle {
    pub fn open(path: &Path, approver: &VerifyingKey) -> Result<(Bundle, Vec<u8>), String> {
        let limit = (uboot_bundle::MAX_MANIFEST + bootctl::uboot_fit::SIZE) as u64;
        let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > limit {
            return Err("not a U-Boot bundle".to_owned());
        }
        let raw = fs::read(path).map_err(|e| e.to_string())?;
        let (manifest, _, image) = uboot_bundle::open(approver, &raw).map_err(|e| e.to_string())?;
        if !manifest.bl2.iter().all(|build| build.is_supported()) {
            return Err("the bundle names a BL2 build that is not supported".to_owned());
        }
        let name = name(&manifest.version, manifest.sequence);
        if !is_name(&name) {
            return Err("the label is not a version name".to_owned());
        }
        let bundle = Bundle {
            name,
            manifest,
            signed: raw[..raw.len() - image.len()].to_vec(),
            path: path.to_owned(),
        };
        Ok((bundle, image.to_vec()))
    }

    fn image(&self, approver: &VerifyingKey) -> Option<Vec<u8>> {
        let (found, image) = Bundle::open(&self.path, approver).ok()?;
        (found.signed == self.signed).then_some(image)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Bundles {
    approver: Option<VerifyingKey>,
    list: Vec<Bundle>,
    kept: Vec<Bundle>,
    skipped: Vec<String>,
}

impl Bundles {
    pub fn load(state: &Path, approver: &VerifyingKey) -> Result<Bundles, String> {
        let dir = state.join(DIRECTORY);
        let mut found: Vec<Bundle> = Vec::new();
        let mut skipped = Vec::new();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries.collect::<Result<Vec<_>, _>>(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        };
        for entry in entries.map_err(|e| format!("{DIRECTORY}: {e}"))? {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != EXTENSION) {
                continue;
            }
            match Bundle::open(&path, approver) {
                Ok((bundle, _)) => found.push(bundle),
                Err(e) => skipped.push(skip(&path, &format!("used: {e}"))),
            }
        }
        found.sort_by(|x, y| {
            let newest = y.manifest.sequence.cmp(&x.manifest.sequence);
            newest.then_with(|| x.path.cmp(&y.path))
        });
        let mut list: Vec<Bundle> = Vec::new();
        let mut kept: Vec<Bundle> = Vec::new();
        for bundle in found {
            let sequence = bundle.manifest.sequence;
            if list.last().is_some_and(|b| b.manifest.sequence == sequence) {
                let why = "offered: another bundle has this sequence";
                skipped.push(skip(&bundle.path, why));
                kept.push(bundle);
            } else if list.len() == OFFERED {
                kept.push(bundle);
            } else {
                list.push(bundle);
            }
        }
        list.reverse();
        Ok(Bundles {
            approver: Some(*approver),
            list,
            kept,
            skipped,
        })
    }

    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn names(&self) -> Vec<String> {
        self.list.iter().map(|b| b.name.clone()).collect()
    }

    pub fn offer(&self) -> Option<&Bundle> {
        self.list.last()
    }

    pub fn named(&self, name: &str) -> Option<&Bundle> {
        self.list.iter().find(|b| b.name == name)
    }

    pub fn holding(&self, slot: Slot, id: &[u8; 32]) -> Option<&Bundle> {
        let mut all = self.list.iter().chain(&self.kept);
        all.find(|b| b.manifest.loader(slot).id == *id)
    }

    pub fn image(&self, bundle: &Bundle) -> Option<Vec<u8>> {
        bundle.image(self.approver.as_ref()?)
    }
}

pub trait Unit {
    fn statement(&self, nonce: &Nonce) -> Result<Vec<u8>, LinkError>;
    fn stage(&self, bundle: &Bundle, image: &[u8]) -> Result<(), StageFailure>;
    fn try_loader(&self, from: &BootId, slot: Slot, signed: &[u8]) -> Result<(), LinkError>;
    fn reach(&self, boot_id: &BootId) -> bool;
    fn confirm(&self, confirmation: &[u8; SIGNATURE_BYTES]) -> Result<(), LinkError>;
}

pub(crate) struct Wire<'a> {
    pub link: &'a Link,
    pub install: &'a Endpoint,
}

impl Unit for Wire<'_> {
    fn statement(&self, nonce: &Nonce) -> Result<Vec<u8>, LinkError> {
        self.link.loader_statement(nonce)
    }

    fn stage(&self, bundle: &Bundle, image: &[u8]) -> Result<(), StageFailure> {
        self.install
            .install_loader(&bundle.signed, image, &bundle.manifest.b.sha256)
    }

    fn try_loader(&self, from: &BootId, slot: Slot, signed: &[u8]) -> Result<(), LinkError> {
        self.link.try_loader(from, slot, signed)
    }

    fn reach(&self, boot_id: &BootId) -> bool {
        self.link.reach(boot_id)
    }

    fn confirm(&self, confirmation: &[u8; SIGNATURE_BYTES]) -> Result<(), LinkError> {
        self.link.confirm_loader(confirmation)
    }
}

#[derive(Clone, Debug)]
pub enum Next<'a> {
    Wait(&'static str),
    Finish(Option<&'static str>),
    Stage,
    Try(Slot, &'a Bundle),
    Confirm,
}

pub fn copy_missing(bundles: &Bundles, status: &Status) -> bool {
    let on_b = matches!(status.guard, Guard::Stable { slot: Slot::B, .. });
    on_b && status
        .running
        .is_some_and(|id| bundles.holding(Slot::B, &id).is_none())
}

pub fn running_name(bundles: &Bundles, status: &Status) -> Option<String> {
    let id = status.running?;
    Slot::ALL.into_iter().find_map(|slot| {
        if let Some(bundle) = bundles.holding(slot, &id) {
            return Some(bundle.name.clone());
        }
        match status.held(slot) {
            Held::Loader {
                id: held,
                sequence,
                label,
                ..
            } if *held == id => Some(name(label, *sequence)),
            _ => None,
        }
    })
}

fn holds(status: &Status, slot: Slot, manifest: &Manifest) -> bool {
    let want = manifest.loader(slot);
    matches!(
        status.held(slot),
        Held::Loader { sha256, id, .. } if *sha256 == want.sha256 && *id == want.id
    )
}

fn armed(status: &Status, trial: Slot) -> bool {
    let mut page = vec![0; READ_LEN];
    page[RECORD_AT..].copy_from_slice(&status.record);
    Bl2Record::strict(&page).is_ok_and(|record| record.phase() == Phase::Armed { trial })
}

pub fn next<'a>(
    seen: &Statement,
    target: &'a Bundle,
    bundles: &'a Bundles,
    sent: Option<&Sent>,
) -> Next<'a> {
    let status = &seen.status;
    let tried = sent.filter(|s| s.from != seen.boot_id);
    match status.guard {
        Guard::Armed(_) => Next::Wait("uboot_armed"),
        Guard::Failed(_) => Next::Wait("uboot_repair_pending"),
        Guard::Unproven(_) | Guard::Repaired { .. } => Next::Wait("uboot_restart_pending"),
        Guard::None(_) => Next::Wait("uboot_guard_closed"),
        Guard::Trial(slot) => {
            let Some(sent) = tried.filter(|s| s.slot == slot && status.running == Some(s.id))
            else {
                return Next::Wait("uboot_trial_of_another_loader");
            };
            let known = bundles
                .holding(slot, &sent.id)
                .is_some_and(|bundle| holds(status, slot, &bundle.manifest));
            if !known || !armed(status, slot) {
                return Next::Wait("uboot_trial_not_proven");
            }
            if !status.os_committed {
                return Next::Wait("uboot_trial_without_committed_os");
            }
            Next::Confirm
        }
        Guard::Stable { slot, .. } => {
            let Some(running) = status.running else {
                return Next::Wait("uboot_guard_closed");
            };
            if running == target.manifest.loader(slot).id {
                return Next::Finish(None);
            }
            match (slot, tried.map(|s| s.slot)) {
                (Slot::A, Some(Slot::B)) => return Next::Finish(Some("trial_failed")),
                (Slot::B, Some(Slot::A)) => return Next::Finish(Some("sync_failed")),
                (Slot::B, Some(Slot::B)) => return Next::Finish(Some("another_loader_running")),
                _ => {}
            }
            if !status.os_committed {
                return Next::Wait("uboot_needs_committed_os");
            }
            match slot {
                Slot::A if holds(status, Slot::B, &target.manifest) => Next::Try(Slot::B, target),
                Slot::A => Next::Stage,
                Slot::B => match bundles.holding(Slot::B, &running) {
                    Some(bundle) if holds(status, Slot::B, &bundle.manifest) => {
                        Next::Try(Slot::A, bundle)
                    }
                    _ => Next::Finish(Some(UNKNOWN)),
                },
            }
        }
    }
}
