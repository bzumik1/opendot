use crate::api::{Back, KeyMode, Mode, Outcome, Stop};
use crate::core::bl2::First;
use crate::core::bytes::{is_hex, nonce, text};
use crate::core::package::{Build, Halves, Uboot};
use crate::core::plan::{Plan, Slot, StepKind};
use crate::core::record::SlotRecord;
use crate::core::store::{Digest, Store};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub full: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MtdInfo {
    pub index: u32,
    pub size: u64,
    pub erase: u64,
    pub write: u64,
    pub oob: u64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub mtd: u32,
    pub index: u32,
    pub offset: u64,
    pub length: u64,
    pub bytes: u64,
    pub sha256: String,
    pub ecc: Vec<u64>,
    pub boot: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub version: u32,
    pub mtds: Vec<MtdInfo>,
    pub parts: Vec<Part>,
    pub complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportEntry {
    pub step: String,
    pub boot: String,
    pub slot: Slot,
    pub seq: u32,
    pub fit: Option<String>,
    pub mac: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CopyState {
    Done,
    Declined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provision {
    No,
    Started,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageChoice {
    pub a: Build,
    pub b: Build,
    #[serde(default)]
    pub uboot: Option<Digest>,
    #[serde(default)]
    pub pair: Option<Halves>,
}

impl PackageChoice {
    pub fn new(a: Build, b: Build, uboot: Uboot) -> PackageChoice {
        let (uboot, pair) = match uboot {
            Uboot::Single(digest) => (Some(digest), None),
            Uboot::Pair(halves) => (None, Some(halves)),
        };
        PackageChoice { a, b, uboot, pair }
    }

    fn one_uboot(&self) -> bool {
        match (&self.uboot, &self.pair) {
            (Some(single), None) => is_hex(&single.sha256, 64),
            (None, Some(pair)) => [&pair.a, &pair.b]
                .iter()
                .all(|half| is_hex(&half.sha256, 64) && is_hex(&half.id, 64)),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageFile {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeysChoice {
    pub mode: KeyMode,
    pub device_pub: Option<String>,
    pub stage: Vec<StageFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Presaved {
    pub bytes: u64,
    pub sha256: String,
    pub boot: String,
    pub ota: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    pub version: u32,
    pub revision: u64,
    pub nonce: String,
    pub position: usize,
    pub started: bool,
    pub mode: Mode,
    pub rollback: Option<Back>,
    pub resume: Option<usize>,
    pub verified: Vec<String>,
    pub reports: Vec<ReportEntry>,
    pub files: BTreeMap<String, FileEntry>,
    pub volumes: BTreeMap<String, String>,
    pub records: BTreeMap<String, SlotRecord>,
    pub seq: Option<u32>,
    pub idme_peb: Option<usize>,
    pub attached: bool,
    pub copy: Option<CopyState>,
    pub package: Option<PackageChoice>,
    pub keys: Option<KeysChoice>,
    pub presave: Option<Presaved>,
    pub provision: Provision,
    pub first: Option<First>,
    pub barred: bool,
}

pub fn new_journal() -> Journal {
    Journal {
        version: 1,
        revision: 0,
        nonce: nonce(),
        position: 0,
        started: false,
        mode: Mode::Forward,
        rollback: None,
        resume: None,
        verified: Vec::new(),
        reports: Vec::new(),
        files: BTreeMap::new(),
        volumes: BTreeMap::new(),
        records: BTreeMap::new(),
        seq: None,
        idme_peb: None,
        attached: false,
        copy: None,
        package: None,
        keys: None,
        presave: None,
        provision: Provision::No,
        first: None,
        barred: false,
    }
}

fn damaged() -> Stop {
    Stop::new("E_SESSION", "session.json in this folder is damaged.")
}

fn reported(plan: &Plan, journal: &Journal) -> bool {
    plan.forward.iter().take(journal.position).all(|step| {
        step.kind != StepKind::Report || journal.reports.iter().any(|entry| entry.step == step.id)
    })
}

fn sound(plan: &Plan, journal: &Journal) -> bool {
    journal.files.values().all(|file| is_hex(&file.sha256, 64))
        && journal.revision <= 9_007_199_254_740_991
        && journal
            .package
            .as_ref()
            .is_none_or(PackageChoice::one_uboot)
        && reported(plan, journal)
        && journal.resume.is_none_or(|at| at < plan.forward.len())
        && (!journal.attached
            || (journal
                .volumes
                .get("idme_nand")
                .is_some_and(|sum| is_hex(sum, 64))
                && journal.idme_peb.is_some()))
}

pub fn check_journal(plan: &Plan, value: serde_json::Value) -> Outcome<Journal> {
    let serde_json::Value::Object(found) = value else {
        return Err(damaged());
    };
    let position = found.get("position").and_then(serde_json::Value::as_u64);
    let own = found.get("nonce").and_then(serde_json::Value::as_str);
    if found.get("version").and_then(serde_json::Value::as_u64) != Some(1)
        || position.is_none_or(|at| at as usize >= plan.forward.len())
        || !own.is_some_and(|own| is_hex(own, 16))
    {
        return Err(Stop::new(
            "E_SESSION",
            "session.json in this folder belongs to another version.",
        ));
    }
    let serde_json::Value::Object(mut merged) =
        serde_json::to_value(new_journal()).map_err(|_| damaged())?
    else {
        return Err(damaged());
    };
    for (key, value) in found {
        merged.insert(key, value);
    }
    let journal: Journal =
        serde_json::from_value(serde_json::Value::Object(merged)).map_err(|_| damaged())?;
    if !sound(plan, &journal) {
        return Err(damaged());
    }
    Ok(journal)
}

pub fn read_journal(plan: &Plan, store: &Store) -> Outcome<Option<Journal>> {
    if store.open("session.json")?.is_none() {
        return Ok(None);
    }
    let raw = store.load("session.json", Some(1_048_576))?;
    let value: serde_json::Value = text(&raw)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(damaged)?;
    check_journal(plan, value).map(Some)
}

pub fn write_journal(store: &Store, journal: &Journal) -> Outcome<()> {
    let mut text = serde_json::to_string_pretty(journal)
        .map_err(|e| Stop::new("E_UNEXPECTED", e.to_string()))?;
    text.push('\n');
    store.save("session.json", text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_the_ones_the_browser_engine_writes() {
        let value = serde_json::to_value(new_journal()).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let order = [
            "version",
            "revision",
            "nonce",
            "position",
            "started",
            "mode",
            "rollback",
            "resume",
            "verified",
            "reports",
            "files",
            "volumes",
            "records",
            "seq",
            "idmePeb",
            "attached",
            "copy",
            "package",
            "keys",
            "presave",
            "provision",
            "first",
            "barred",
        ];
        assert_eq!(keys, order);
        keys.sort_unstable();
        assert_eq!(keys.len(), 23);
    }

    #[test]
    fn camel_case_inside_nested_records() {
        let mut journal = new_journal();
        journal.keys = Some(KeysChoice {
            mode: KeyMode::NoUpdates,
            device_pub: None,
            stage: vec![StageFile {
                name: "x".into(),
                bytes: 1,
                sha256: "y".into(),
            }],
        });
        journal.files.insert(
            "f".into(),
            FileEntry {
                path: "p".into(),
                bytes: 1,
                sha256: "s".into(),
                full: "f".into(),
                fit: None,
            },
        );
        let text = serde_json::to_string(&journal).unwrap();
        assert!(text.contains("\"devicePub\":null"));
        assert!(text.contains("\"mode\":\"no-updates\""));
        assert!(!text.contains("\"fit\""));
        let back: Journal = serde_json::from_str(&text).unwrap();
        assert_eq!(back, journal);
    }
}
