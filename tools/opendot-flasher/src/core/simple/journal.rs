use crate::api::{Outcome, SimpleProblem, Stop};
use crate::core::store::{Store, read_all};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const NAME: &str = "simple.json";
pub const FOREIGN: &str =
    "This folder belongs to the simple installation. Open it with the program.";
const VERSION: u32 = 1;
pub const ORDER: &str = "factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, uboot_b, uboot_a, userdata";
const LIMIT: u64 = 1 << 20;

pub const SAVED: [&str; 7] = [
    "boot_a", "boot_b", "system_a", "system_b", "cache", "uboot_a", "uboot_b",
];
pub const API_KEY: &str = "unit/stage/api.key";
pub const FILES: [&str; 7] = [
    "unit/login",
    "unit/host.pub",
    "unit/access/wpa_supplicant.conf",
    "unit/access/authorized_keys",
    "unit/access/dropbear_ed25519_host_key",
    "unit/access/wlan-mac",
    API_KEY,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Check,
    Connect,
    Read,
    Identify,
    Save,
    Second,
    Form,
    Accept,
    Cycle2,
    Open,
    VerifyFactory,
    Access,
    Provision,
    Baseline,
    SystemB,
    BootB,
    Record1,
    SystemA,
    BootA,
    Record2,
    VerifyAll,
    RamUboot,
    DryRun,
    Cycle3,
    Reopen,
    VerifyAgain,
    Pair,
    VerifyPair,
    Close,
    Cycle4,
    FirstReport,
    Trial,
    Done,
    Restore,
    Cleanup,
    Restored,
}

impl Phase {
    pub const ALL: [Phase; 36] = [
        Phase::Check,
        Phase::Connect,
        Phase::Read,
        Phase::Identify,
        Phase::Save,
        Phase::Second,
        Phase::Form,
        Phase::Accept,
        Phase::Cycle2,
        Phase::Open,
        Phase::VerifyFactory,
        Phase::Access,
        Phase::Provision,
        Phase::Baseline,
        Phase::SystemB,
        Phase::BootB,
        Phase::Record1,
        Phase::SystemA,
        Phase::BootA,
        Phase::Record2,
        Phase::VerifyAll,
        Phase::RamUboot,
        Phase::DryRun,
        Phase::Cycle3,
        Phase::Reopen,
        Phase::VerifyAgain,
        Phase::Pair,
        Phase::VerifyPair,
        Phase::Close,
        Phase::Cycle4,
        Phase::FirstReport,
        Phase::Trial,
        Phase::Done,
        Phase::Restore,
        Phase::Cleanup,
        Phase::Restored,
    ];

    pub fn next(self) -> Phase {
        Phase::ALL[(self as usize + 1).min(Phase::ALL.len() - 1)]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pinned {
    pub name: String,
    pub serial: u32,
    pub digest: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecondState {
    #[default]
    None,
    Done,
    Declined,
    Lost,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Second {
    pub state: SecondState,
    pub folder: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub boot_id: String,
    pub order: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub step: Phase,
    pub volume: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Restart {
    Armed,
    Start,
    Ram,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sum {
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trial {
    pub boot_before: String,
    pub sent: bool,
    pub boot_a: Option<String>,
    pub seen_a: bool,
    pub back_b: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Back {
    pub from: Phase,
    pub volumes_done: bool,
    pub redone: bool,
    pub verified: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reserve {
    Checked,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ending {
    pub started: bool,
    pub reserve: Option<Reserve>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    pub version: u32,
    pub revision: u64,
    pub phase: Phase,
    pub release: Option<Pinned>,
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unit_locked: bool,
    pub idme_peb: Option<u32>,
    pub dump: u32,
    pub dump_sum: Option<String>,
    pub second: Second,
    pub volumes: BTreeMap<String, String>,
    pub factory_list: Option<String>,
    pub files: BTreeMap<String, String>,
    pub mac: Option<String>,
    pub accepting: Option<String>,
    pub acceptance: Option<Proof>,
    pub write: Option<Open>,
    pub damaged: BTreeSet<String>,
    pub attached: bool,
    pub written: bool,
    pub baseline: Option<Sum>,
    pub cold_starts: Vec<String>,
    pub restart: Option<Restart>,
    pub nand_start: bool,
    pub recheck: bool,
    pub recovery: bool,
    pub later: u32,
    pub trial: Option<Trial>,
    pub restore: Option<Back>,
    pub result: Option<Ending>,
    pub silent_again: bool,
    pub problem: Option<SimpleProblem>,
}

impl Journal {
    pub fn new() -> Journal {
        Journal {
            version: VERSION,
            ..Journal::default()
        }
    }

    pub(super) fn sound(&self) -> bool {
        let restoring = matches!(
            self.phase,
            Phase::Restore | Phase::Cleanup | Phase::Restored
        );
        let from = self.restore.as_ref().map_or(self.phase, |back| back.from);
        restoring == self.restore.is_some()
            && from < Phase::Restore
            && self.gathered(from)
            && self.proven(from)
            && self.writing(from)
            && self.ending(from)
            && self.going_back(from)
    }

    fn gathered(&self, from: Phase) -> bool {
        let past = |step: Phase| from > step;
        let backup = self.unit.is_some()
            && self.idme_peb.is_some()
            && self.dump_sum.is_some()
            && self.factory_list.is_some()
            && SAVED.iter().all(|name| self.volumes.contains_key(*name));
        let access = self.mac.is_some() && FILES.iter().all(|path| self.files.contains_key(*path));
        let no_access = self.mac.is_none() && self.files.is_empty();
        let second = match self.second.state {
            _ if self.recovery => self.second.state == SecondState::None,
            SecondState::None => from <= Phase::Second,
            SecondState::Lost => from == Phase::Second,
            SecondState::Declined => from != Phase::Second,
            SecondState::Done => from > Phase::Second,
        };
        (from == Phase::Check || self.release.is_some())
            && (from >= Phase::Read || self.dump == 0)
            && (!past(Phase::Read) || self.dump >= 1)
            && (!past(Phase::Identify) || self.unit.is_some())
            && (self.unit.is_none() || self.dump > 0)
            && (!self.unit_locked || self.unit.is_some())
            && (!past(Phase::Save) || backup)
            && (access || no_access && !past(Phase::Form))
            && second
            && self.second.folder.is_some() == (self.second.state == SecondState::Done)
    }

    fn proven(&self, from: Phase) -> bool {
        let past = |step: Phase| from > step;
        let starts = self.cold_starts.iter().collect::<BTreeSet<_>>().len();
        let proof = match &self.acceptance {
            Some(proof) => {
                past(Phase::Accept)
                    && !self.recovery
                    && proof.order == ORDER
                    && self.cold_starts.contains(&proof.boot_id)
                    && self.accepting.as_ref() == Some(&proof.boot_id)
            }
            None => !past(Phase::Accept) || self.recovery,
        };
        proof
            && (self.accepting.is_none() || from >= Phase::Accept)
            && (self.recovery || !past(Phase::Connect) || starts >= 1)
            && (self.recovery || !past(Phase::Cycle2) || starts >= 2)
            && match self.baseline {
                Some(_) => past(Phase::Baseline),
                None => !past(Phase::Baseline) || self.recovery,
            }
    }

    fn writing(&self, from: Phase) -> bool {
        let forward = self.restore.is_none();
        let fits = |step: Phase, volume: Option<&str>| match volume {
            Some(name) => SAVED.contains(&name) && self.damaged.contains(name),
            None => {
                self.recheck
                    || !matches!(
                        step,
                        Phase::SystemB
                            | Phase::BootB
                            | Phase::Record1
                            | Phase::SystemA
                            | Phase::BootA
                            | Phase::Record2
                    )
            }
        };
        let open = self.write.as_ref().is_none_or(|open| {
            let volume = open.volume.as_deref();
            let of_step = match open.step {
                Phase::SystemB => volume.is_none_or(|name| name == "system_b"),
                Phase::BootB => volume.is_none_or(|name| name == "boot_b"),
                Phase::Record1 | Phase::Record2 => volume.is_none_or(|name| name == "cache"),
                Phase::SystemA => volume.is_none_or(|name| name == "system_a"),
                Phase::BootA => volume.is_none_or(|name| name == "boot_a"),
                Phase::Restore => true,
                _ => volume.is_none(),
            };
            let step = open.step == from || (!forward && open.step == Phase::Restore);
            self.written && step && of_step && fits(open.step, volume)
        });
        let allowed: &[&str] = match from {
            Phase::SystemB => &["system_b", "boot_b"],
            Phase::BootB => &["boot_b"],
            Phase::Record1 | Phase::Record2 => &["cache"],
            Phase::SystemA => &["system_a", "boot_a"],
            Phase::BootA => &["boot_a"],
            Phase::Pair => &["uboot_a", "uboot_b"],
            _ => &[],
        };
        let damaged = self.damaged.iter().all(|name| {
            SAVED.contains(&name.as_str()) && (!forward || allowed.contains(&name.as_str()))
        });
        open && damaged
            && (!self.written || self.attached && from >= Phase::Access)
            && (from <= Phase::Access || self.written)
            && (!self.attached || self.dump >= 1 && self.factory_list.is_some())
            && (!self.recheck || self.written)
            && match self.restart {
                Some(Restart::Start) => {
                    matches!(self.phase, Phase::Cycle4 | Phase::FirstReport)
                }
                Some(Restart::Ram) => self.phase == Phase::RamUboot,
                _ => true,
            }
    }

    fn ending(&self, from: Phase) -> bool {
        let trial = self.trial.as_ref().is_none_or(|trial| {
            trial.seen_a == trial.boot_a.is_some()
                && (!trial.seen_a || trial.sent)
                && (!trial.back_b || trial.seen_a)
                && !trial.boot_before.is_empty()
                && !self.cold_starts.contains(&trial.boot_before)
                && trial.boot_a.as_ref().is_none_or(|boot| {
                    !boot.is_empty()
                        && *boot != trial.boot_before
                        && !self.cold_starts.contains(boot)
                })
        });
        let result = match (from, &self.result) {
            (Phase::Trial, None) => true,
            (Phase::Trial, Some(ending)) => ending.started && ending.reserve.is_none(),
            (Phase::Done, Some(ending)) if ending.started => {
                self.trial.as_ref().is_some_and(|trial| {
                    trial.sent
                        && ending.reserve.is_some()
                        && trial.back_b == (ending.reserve == Some(Reserve::Checked))
                })
            }
            (Phase::Done, Some(ending)) => {
                ending.reserve.is_none() && self.trial.is_none() && self.silent_again
            }
            (Phase::Done, None) => false,
            (_, result) => result.is_none(),
        };
        let open = self.trial.as_ref().is_some_and(|trial| !trial.back_b);
        trial
            && result
            && (from >= Phase::Trial || self.trial.is_none())
            && (from != Phase::Trial || open)
            && (!self.silent_again || from >= Phase::FirstReport)
    }

    fn going_back(&self, from: Phase) -> bool {
        let done = self
            .restore
            .as_ref()
            .is_some_and(|back| back.volumes_done && back.verified);
        (self.restore.is_none() || self.written)
            && (!self.recovery
                || self.restore.is_some() && self.attached && from == Phase::VerifyAll)
            && (!matches!(self.phase, Phase::Cleanup | Phase::Restored)
                || done && self.damaged.is_empty())
            && (!matches!(self.phase, Phase::Done | Phase::Cleanup | Phase::Restored)
                || self.write.is_none())
            && (!matches!(self.phase, Phase::Done | Phase::Restored) || self.restart.is_none())
    }
}

fn damaged() -> Stop {
    Stop::new(
        "E_SESSION",
        "The record of the installation in this folder is damaged or of another version.",
    )
}

pub fn read(store: &Store) -> Outcome<Option<Journal>> {
    let Some(source) = store.open(NAME)? else {
        return Ok(None);
    };
    let data = read_all(source.as_ref(), Some(LIMIT)).map_err(|_| damaged())?;
    parse(&data).map(Some)
}

pub fn parse(data: &[u8]) -> Outcome<Journal> {
    let journal: Journal = serde_json::from_slice(data).map_err(|_| damaged())?;
    if journal.version != VERSION || !journal.sound() {
        return Err(damaged());
    }
    Ok(journal)
}

pub fn write(store: &Store, journal: &mut Journal) -> Outcome<()> {
    journal.revision += 1;
    debug_assert!(journal.sound(), "unsound at {:?}", journal.phase);
    let data = serde_json::to_vec(journal).map_err(|_| damaged())?;
    store.save(NAME, &data)
}
