use super::backup::whole_manifest;
use crate::api::Outcome;
use crate::core::backup::{ecc_offsets, ubi_source};
use crate::core::bl2::{First, first_copy};
use crate::core::identify::{contested, data_sha};
use crate::core::plan::Plan;
use crate::core::store::Store;
use crate::core::ubi::{UbiMap, choose_ubi, read_volume};
use std::collections::BTreeMap;

const COMMAND: usize = 32;
const LOADERS: &str = "misc";
const SETTINGS: &str = "persist";
const USER: &str = "userdata";
pub const COMPARED: [&str; 8] = [
    "boot_a", "boot_b", "system_a", "system_b", "cache", "uboot_a", "uboot_b", SETTINGS,
];

pub enum Change {
    Nothing,
    Known,
    Foreign(Vec<String>),
}

struct Reading {
    sequence: u32,
    partitions: BTreeMap<String, String>,
    volumes: BTreeMap<String, String>,
    misc: Vec<u8>,
}

fn reading(plan: &Plan, store: &Store, map: &UbiMap) -> Outcome<Reading> {
    let manifest = whole_manifest(store)?;
    let source = ubi_source(plan, store, &manifest)?;
    let mut partitions = BTreeMap::new();
    for mtd in &manifest.mtds {
        if mtd.index as usize != plan.device.ubi_mtd {
            let sum = data_sha(plan, store, &manifest, mtd.index)?;
            partitions.insert(mtd.name.clone(), sum);
        }
    }
    let mut volumes = BTreeMap::new();
    let mut misc = Vec::new();
    for volume in plan.volumes.iter().filter(|volume| volume.name != USER) {
        let hash = read_volume(plan, &source, map, &volume.name, &mut |data| {
            if volume.name == LOADERS {
                misc.extend_from_slice(data);
            }
            Ok(())
        })?;
        volumes.insert(volume.name.clone(), hash.sha256);
    }
    Ok(Reading {
        sequence: map.image_seq,
        partitions,
        volumes,
        misc,
    })
}

fn idle(misc: &[u8]) -> bool {
    let empty = |blank: u8| {
        misc.get(..COMMAND)
            .is_some_and(|command| command.iter().all(|byte| *byte == blank))
    };
    first_copy(misc) == First::A && (empty(0) || empty(0xff))
}

pub fn compare(plan: &Plan, before: &Store, after: &Store, map: &UbiMap) -> Outcome<Change> {
    let manifest = whole_manifest(before)?;
    let source = ubi_source(plan, before, &manifest)?;
    let first = choose_ubi(plan, &source)?;
    let ecc = ecc_offsets(plan, &manifest);
    let doubtful = !contested(plan, &source, &ecc, &first, &COMPARED)?.is_empty();
    let was = reading(plan, before, &first)?;
    let now = reading(plan, after, map)?;
    let mut foreign = Vec::new();
    if now.sequence != was.sequence {
        foreign.push("flash".to_owned());
    }
    foreign.extend(
        now.partitions
            .iter()
            .filter(|(name, sum)| was.partitions.get(*name) != Some(*sum))
            .map(|(name, _)| name.clone()),
    );
    if !idle(&now.misc) {
        foreign.push(LOADERS.to_owned());
    }
    let mut known = doubtful;
    for (name, _) in now
        .volumes
        .iter()
        .filter(|(name, sum)| was.volumes.get(*name) != Some(*sum))
    {
        if COMPARED.contains(&name.as_str()) || name == LOADERS {
            known = true;
        } else {
            foreign.push(name.clone());
        }
    }
    Ok(if !foreign.is_empty() {
        Change::Foreign(foreign)
    } else if known {
        Change::Known
    } else {
        Change::Nothing
    })
}
