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
#[serde(rename_all = "kebab-case")]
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
    WritePair,
    VerifyPair,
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

impl Step {
    pub fn writes(&self) -> Vec<&str> {
        match (self.kind, self.volume.as_deref()) {
            (StepKind::WritePair, _) => vec!["uboot_a", "uboot_b"],
            (StepKind::Write, Some(volume)) => vec![volume],
            _ => Vec::new(),
        }
    }

    pub fn handles_uboot(&self) -> bool {
        matches!(self.kind, StepKind::WritePair | StepKind::VerifyPair)
            || self
                .volume
                .as_deref()
                .is_some_and(|name| name.starts_with("uboot_"))
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairStep {
    pub kind: StepKind,
    pub title: String,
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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallerUsbId {
    pub vendor_id: u16,
    pub product_id: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerUsb {
    pub serial: String,
    pub loader: InstallerUsbId,
    pub installer: InstallerUsbId,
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
pub struct Partition {
    pub name: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Firmware {
    pub tee: String,
    pub scp: String,
    pub mcupm: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Known {
    pub partitions: Vec<Partition>,
    pub bl2_prefix: String,
    pub firmware: Firmware,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub version: u32,
    pub limits: Limits,
    pub device: Device,
    pub usb: InstallerUsb,
    pub flasher_fits: Vec<String>,
    pub flash_tools: Vec<String>,
    pub reboot_tools: Vec<String>,
    pub known_uboot: Vec<String>,
    pub anti_rollback_version: u32,
    pub release_keys: Vec<String>,
    pub release_serial: u32,
    pub known: Known,
    pub volumes: Vec<Volume>,
    pub writable: Vec<String>,
    pub records: BTreeMap<String, RecordSpec>,
    pub forward: Vec<Step>,
    pub pair: BTreeMap<String, PairStep>,
    #[serde(skip)]
    forward_pair: Vec<Step>,
    pub rollback: Vec<RollbackItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    pub volumes: BTreeMap<String, String>,
    pub records: Vec<String>,
    pub cache_open: bool,
}

impl InstallerUsb {
    pub fn has_test_numbers(&self) -> bool {
        [&self.loader, &self.installer]
            .iter()
            .any(|id| id.vendor_id == 0x1209 && id.product_id <= 0x0010)
    }
}

impl Plan {
    pub fn parse(text: &str) -> Outcome<Plan> {
        let mut plan: Plan =
            serde_json::from_str(text).map_err(|e| plain(format!("bad plan: {e}")))?;
        plan.forward_pair = plan
            .forward
            .iter()
            .map(|step| match plan.pair.get(&step.id) {
                None => step.clone(),
                Some(other) => Step {
                    id: step.id.clone(),
                    stage: step.stage,
                    kind: other.kind,
                    title: other.title.clone(),
                    confirm: None,
                    expect: None,
                    cold: false,
                    after_trial: false,
                    command: None,
                    all: false,
                    volume: None,
                    file: None,
                },
            })
            .collect();
        Ok(plan)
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

    pub fn steps_for(&self, pair: bool) -> &[Step] {
        if pair {
            &self.forward_pair
        } else {
            &self.forward
        }
    }

    pub fn step_at(&self, position: usize, pair: bool) -> &Step {
        &self.steps_for(pair)[position]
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

    pub fn expected_at(&self, position: usize, pair: bool) -> Expected {
        let mut volumes = BTreeMap::new();
        for name in &self.writable {
            if name != "cache" {
                volumes.insert(name.clone(), format!("old/{name}"));
            }
        }
        let mut record = "old/cache".to_owned();
        let mut cache_open = false;
        let mut records = Vec::new();
        for (index, step) in self.steps_for(pair).iter().enumerate().take(position + 1) {
            if step.kind == StepKind::WritePair {
                for volume in step.writes() {
                    if index == position {
                        volumes.remove(volume);
                    } else {
                        volumes.insert(volume.to_owned(), format!("new/{volume}"));
                    }
                }
                continue;
            }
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
    fn usb_numbers_of_private_tests_are_not_in_a_release() {
        let plan = Plan::shipped();
        assert_eq!(plan.usb.serial, "OPENDOT-INSTALLER");
        assert_ne!(plan.usb.loader, plan.usb.installer);
        assert!(plan.release_keys.is_empty() || !plan.usb.has_test_numbers());
        let installed = (plan.device.serial.vendor, plan.device.serial.product);
        assert_eq!(installed, (0x0525, 0xa4a7));
        for id in [&plan.usb.loader, &plan.usb.installer] {
            assert_ne!((id.vendor_id, id.product_id), installed);
        }
        let mut usb = InstallerUsb {
            serial: plan.usb.serial.clone(),
            loader: InstallerUsbId {
                vendor_id: 0x1209,
                product_id: 0x0001,
            },
            installer: InstallerUsbId {
                vendor_id: 0x1209,
                product_id: 0xbee1,
            },
        };
        assert!(usb.has_test_numbers());
        usb.loader.product_id = 0x0011;
        assert!(!usb.has_test_numbers());
        usb.installer.product_id = 0x0010;
        assert!(usb.has_test_numbers());
    }

    #[test]
    fn expected_volumes_follow_the_writes() {
        let plan = Plan::shipped();
        let at = plan.step_index("system-b").unwrap();
        let now = plan.expected_at(at, false);
        assert!(!now.volumes.contains_key("system_b"));
        assert!(!now.volumes.contains_key("boot_b"));
        assert_eq!(now.volumes["system_a"], "old/system_a");
        assert_eq!(now.records, vec!["old/cache".to_owned()]);
        let cache = plan.step_index("record-first").unwrap();
        let now = plan.expected_at(cache, false);
        assert!(now.cache_open);
        assert_eq!(now.volumes["system_b"], "new/system_b");
        assert_eq!(
            now.records,
            vec!["old/cache".to_owned(), "records/first".to_owned()]
        );
    }

    #[test]
    fn a_pair_writes_both_copies_at_once() {
        let plan = Plan::shipped();
        assert_eq!(plan.steps_for(true).len(), plan.steps_for(false).len());
        let changed: Vec<&str> = plan
            .steps_for(true)
            .iter()
            .zip(plan.steps_for(false))
            .filter(|(pair, single)| pair.kind != single.kind)
            .map(|(pair, _)| pair.id.as_str())
            .collect();
        assert_eq!(changed, ["uboot-a", "uboot-b"]);
        let (a, b) = (
            plan.step_index("uboot-a").unwrap(),
            plan.step_index("uboot-b").unwrap(),
        );
        assert_eq!(plan.step_at(a, true).kind, StepKind::WritePair);
        assert_eq!(plan.step_at(a, true).writes(), ["uboot_a", "uboot_b"]);
        assert_eq!(plan.step_at(a, false).writes(), ["uboot_a"]);
        assert_eq!(plan.step_at(b, true).kind, StepKind::VerifyPair);
        assert!(plan.step_at(b, true).writes().is_empty());
        for pair in [false, true] {
            let handled: Vec<&str> = plan
                .steps_for(pair)
                .iter()
                .filter(|step| step.handles_uboot())
                .map(|step| step.id.as_str())
                .collect();
            assert_eq!(handled, ["uboot-a", "uboot-b"]);
        }
        let now = plan.expected_at(a, true);
        assert!(!now.volumes.contains_key("uboot_a") && !now.volumes.contains_key("uboot_b"));
        let now = plan.expected_at(a, false);
        assert!(!now.volumes.contains_key("uboot_a"));
        assert_eq!(now.volumes["uboot_b"], "old/uboot_b");
        for at in a + 1..plan.forward.len() {
            let now = plan.expected_at(at, true);
            assert_eq!(now.volumes["uboot_a"], "new/uboot_a");
            assert_eq!(now.volumes["uboot_b"], "new/uboot_b");
        }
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
