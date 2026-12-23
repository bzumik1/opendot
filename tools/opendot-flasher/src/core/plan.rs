use crate::api::Outcome;
use crate::core::stop::plain;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const SHIPPED: &str = include_str!("../../../../web-flasher/shared/plan.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    A,
    B,
}

impl Slot {
    pub fn letter(self) -> &'static str {
        match self {
            Slot::A => "a",
            Slot::B => "b",
        }
    }

    pub fn other(self) -> Slot {
        match self {
            Slot::A => Slot::B,
            Slot::B => Slot::A,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitKind {
    OldA,
    NewA,
    NewB,
}

impl FitKind {
    pub fn word(self) -> &'static str {
        match self {
            FitKind::OldA => "old_a",
            FitKind::NewA => "new_a",
            FitKind::NewB => "new_b",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Expect {
    pub slot: Slot,
    pub trial: u8,
    pub seq: u32,
    pub reasons: Vec<String>,
    pub fit: FitKind,
    pub fit_required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepKind {
    Confirm,
    Report,
    Backup,
    Extract,
    Copy,
    Package,
    Keys,
    Attach,
    Presave,
    Provision,
    Write,
    Leave,
    Dryrun,
    Finish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum TrialCommand {
    #[serde(rename = "try-b-helper")]
    TryBHelper,
    #[serde(rename = "try-a")]
    TryA,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub id: String,
    pub stage: u32,
    pub kind: StepKind,
    pub title: String,
    #[serde(default)]
    pub confirm: Option<Vec<String>>,
    #[serde(default)]
    pub expect: Option<Expect>,
    #[serde(default)]
    pub cold: bool,
    #[serde(default)]
    pub after_trial: bool,
    #[serde(default)]
    pub command: Option<TrialCommand>,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub volume: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Which {
    Old,
    New,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RecordSpec {
    pub offset: u32,
    pub active: Slot,
    pub a: Option<Which>,
    pub b: Option<Which>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub line_bytes: usize,
    pub shell_line_bytes: usize,
    pub put_chunk: usize,
    pub get_chunk: usize,
    pub nand_chunk: usize,
    pub retries: usize,
    pub leb: usize,
    pub peb: usize,
    pub page: usize,
    pub oob: usize,
    pub max_fit: usize,
    pub max_boot_fit: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UsbId {
    pub vendor: u16,
    pub product: u16,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub fastboot: UsbId,
    pub serial: UsbId,
    pub gate: BTreeMap<String, String>,
    pub mtd_count: usize,
    pub ubi_mtd: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Volume {
    pub name: String,
    pub id: u32,
    pub lebs: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RollbackItem {
    pub step: String,
    pub file: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub version: u32,
    pub limits: Limits,
    pub device: Device,
    pub flasher_fits: Vec<String>,
    pub flash_tools: Vec<String>,
    pub reboot_tools: Vec<String>,
    pub known_uboot: Vec<String>,
    pub anti_rollback_version: u32,
    pub volumes: Vec<Volume>,
    pub writable: Vec<String>,
    pub records: BTreeMap<String, RecordSpec>,
    pub forward: Vec<Step>,
    pub rollback: Vec<RollbackItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    pub volumes: BTreeMap<String, String>,
    pub records: Vec<String>,
    pub cache_open: bool,
}

impl Plan {
    pub fn parse(text: &str) -> Outcome<Plan> {
        serde_json::from_str(text).map_err(|e| plain(format!("bad plan: {e}")))
    }

    pub fn shipped() -> Plan {
        Plan::parse(SHIPPED).expect("the shipped plan is valid")
    }

    pub fn leb(&self) -> usize {
        self.limits.leb
    }

    pub fn capacity(&self, volume: &str) -> Outcome<usize> {
        self.volumes
            .iter()
            .find(|entry| entry.name == volume)
            .map(|entry| entry.lebs * self.limits.leb)
            .ok_or_else(|| plain(format!("no volume {volume}")))
    }

    pub fn step_index(&self, id: &str) -> Outcome<usize> {
        self.forward
            .iter()
            .position(|step| step.id == id)
            .ok_or_else(|| plain(format!("no step {id}")))
    }

    pub fn provision_index(&self) -> usize {
        self.step_index("provision").expect("plan has provision")
    }

    pub fn first_attach(&self) -> usize {
        self.step_index("attach-1").expect("plan has attach-1")
    }

    pub fn record_names(&self) -> Vec<String> {
        self.records.keys().cloned().collect()
    }

    pub fn expected_at(&self, position: usize) -> Expected {
        let mut volumes = BTreeMap::new();
        for name in &self.writable {
            if name != "cache" {
                volumes.insert(name.clone(), format!("old/{name}"));
            }
        }
        let mut record = "old/cache".to_owned();
        let mut cache_open = false;
        let mut records = Vec::new();
        for (index, step) in self.forward.iter().enumerate().take(position + 1) {
            let (StepKind::Write, Some(volume), Some(file)) =
                (step.kind, step.volume.as_ref(), step.file.as_ref())
            else {
                continue;
            };
            let current = index == position;
            if volume == "cache" {
                if current {
                    records.push(record.clone());
                    cache_open = true;
                }
                record = file.clone();
                continue;
            }
            if volume.starts_with("system_") {
                volumes.remove(&volume.replace("system_", "boot_"));
            }
            if current {
                volumes.remove(volume);
            } else {
                volumes.insert(volume.clone(), file.clone());
            }
        }
        records.push(record);
        Expected {
            volumes,
            records,
            cache_open,
        }
    }

    pub fn rollback_order(&self, named: Slot) -> Vec<RollbackItem> {
        let spare = named.other().letter();
        let named = named.letter();
        let fill = |text: &str| text.replace("SPARE", spare).replace("NAMED", named);
        self.rollback
            .iter()
            .map(|item| RollbackItem {
                step: fill(&item.step),
                file: fill(&item.file),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_plan_is_consistent() {
        let plan = Plan::shipped();
        assert_eq!(plan.forward.len(), 43);
        assert_eq!(plan.provision_index(), 9);
        assert_eq!(plan.first_attach(), 7);
        assert_eq!(plan.capacity("cache").unwrap(), 20 * 258048);
        assert!(plan.capacity("nothing").is_err());
        for step in &plan.forward {
            if let Some(file) = &step.file {
                assert!(!file.is_empty());
            }
        }
    }

    #[test]
    fn expected_volumes_follow_the_writes() {
        let plan = Plan::shipped();
        let at = plan.step_index("system-b").unwrap();
        let now = plan.expected_at(at);
        assert!(!now.volumes.contains_key("system_b"));
        assert!(!now.volumes.contains_key("boot_b"));
        assert_eq!(now.volumes["system_a"], "old/system_a");
        assert_eq!(now.records, vec!["old/cache".to_owned()]);
        let cache = plan.step_index("record-first").unwrap();
        let now = plan.expected_at(cache);
        assert!(now.cache_open);
        assert_eq!(now.volumes["system_b"], "new/system_b");
        assert_eq!(
            now.records,
            vec!["old/cache".to_owned(), "records/first".to_owned()]
        );
    }

    #[test]
    fn rollback_names_are_filled() {
        let plan = Plan::shipped();
        let order = plan.rollback_order(Slot::A);
        assert_eq!(order[2].step, "system_b");
        assert_eq!(order[4].file, "records/back-b");
        assert_eq!(order[5].file, "old/system_a");
    }
}
