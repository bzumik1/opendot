use crate::api::{Outcome, Stop};
use crate::core::bytes::{crc32, hex, le32, le64, sha};
use crate::core::fdt::{Tree, anti_rollback, every_configuration_declares, is_fit, strict_tree};
use crate::core::plan::{Plan, Slot};
use md5::{Digest as _, Md5};
use sha1::Sha1;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub slot: Slot,
    pub sequence: u32,
    pub label: String,
    pub id: String,
    ranges: Vec<Range<usize>>,
}

const KERNEL: &str = "/images/kernel-1";
const CONFIGURATION: &str = "/configurations/conf-1";
const VERSION: &str = "anti-rollback-version";
const MAGIC: &[u8] = b"OpenDot U-Boot 1";
const LOAD: u32 = 0x44e0_0000;
const LOADER_LIMIT: usize = 921_600;
const HASH: &[&str] = &["algo", "value"];
const SHAPE: [(&str, &[&str]); 5] = [
    ("/", &["timestamp", "description", "#address-cells"]),
    ("/images", &[]),
    (
        KERNEL,
        &[
            "description",
            "data",
            "type",
            "arch",
            "os",
            "compression",
            "load",
            "entry",
        ],
    ),
    ("/configurations", &["default"]),
    (CONFIGURATION, &["description", "kernel", VERSION]),
];
const VALUES: [(&str, &str, &[u8]); 6] = [
    ("/configurations", "default", b"conf-1\0"),
    (CONFIGURATION, "kernel", b"kernel-1\0"),
    (KERNEL, "arch", b"arm64\0"),
    (KERNEL, "compression", b"none\0"),
    (KERNEL, "load", &LOAD.to_be_bytes()),
    (KERNEL, "entry", &LOAD.to_be_bytes()),
];

fn refuse<T>(message: impl Into<String>) -> Outcome<T> {
    Err(Stop::new("E_PACKAGE", message))
}

fn damaged<T>(detail: &str) -> Outcome<T> {
    refuse(format!("The U-Boot file is damaged: {detail}."))
}

fn invalid<T>(detail: &str) -> Outcome<T> {
    refuse(format!(
        "The stamp of the U-Boot file is not valid: {detail}."
    ))
}

fn digest(algo: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    match algo {
        b"sha256\0" => Some(sha2::Sha256::digest(data).to_vec()),
        b"sha1\0" => Some(Sha1::digest(data).to_vec()),
        b"md5\0" => Some(Md5::digest(data).to_vec()),
        b"crc32\0" => Some(crc32(data).to_be_bytes().to_vec()),
        _ => None,
    }
}

fn image_of_hash(path: &str) -> Option<&str> {
    let (parent, name) = path.rsplit_once('/')?;
    (name.starts_with("hash") && parent.starts_with("/images/")).then_some(parent)
}

fn check_hashes(tree: &Tree) -> Outcome<Vec<Range<usize>>> {
    let mut ranges = Vec::new();
    for (path, fields) in &tree.nodes {
        let Some(image) = image_of_hash(path) else {
            continue;
        };
        let (Some(data), Some(algo), Some(value)) = (
            tree.field(image, "data"),
            fields.get("algo"),
            fields.get("value"),
        ) else {
            return damaged("a hash in it is not complete");
        };
        let Some(sum) = digest(algo.value, data.value) else {
            return damaged("a hash of an unknown kind is in it");
        };
        if sum != value.value {
            return damaged("a hash in it is wrong");
        }
        ranges.push(value.at..value.at + value.value.len());
    }
    Ok(ranges)
}

fn check_shape<'a>(tree: &Tree<'a>, ranges: &[Range<usize>]) -> Outcome<(usize, &'a [u8])> {
    for (path, fields) in &tree.nodes {
        let hash = image_of_hash(path) == Some(KERNEL);
        let allowed = if hash {
            HASH
        } else {
            match SHAPE.iter().find(|(own, _)| own == path) {
                Some((_, allowed)) => allowed,
                None => return invalid("the file has a foreign part"),
            }
        };
        if fields.keys().any(|name| !allowed.contains(&name.as_str())) {
            return invalid("the file has a foreign property");
        }
        if hash
            && fields
                .get("algo")
                .is_some_and(|algo| algo.value == b"md5\0")
        {
            return invalid("the file has another kind of hash");
        }
    }
    for (path, name, value) in VALUES {
        if tree
            .field(path, name)
            .is_none_or(|have| have.value != value)
        {
            return invalid("the file has a wrong property");
        }
    }
    if ranges.is_empty() {
        return invalid("the file has no hash of the loader");
    }
    let Some(loader) = tree.field(KERNEL, "data") else {
        return invalid("the file has no loader");
    };
    let value = loader.value;
    if value.len() > LOADER_LIMIT {
        return invalid("the loader is too long");
    }
    if value.len() < 72 || value[56..60] != *b"ARMd" || le64(value, 64) != u64::from(LOAD) {
        return invalid("the loader is not an ARM64 image");
    }
    let branch = le32(value, 0);
    let jump = (branch & 0x00ff_ffff) as usize * 4;
    if branch >> 24 != 0x14 || jump < 72 || jump >= value.len() {
        return invalid("the loader does not begin with a branch into itself");
    }
    Ok((loader.at, value))
}

fn label_of(raw: &[u8]) -> Option<String> {
    let length = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
    let (name, rest) = raw.split_at(length);
    let good = !name.is_empty()
        && name
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
        && rest.iter().all(|byte| *byte == 0);
    good.then(|| name.iter().map(|byte| *byte as char).collect())
}

fn read_stamp(data: &[u8], tree: &Tree, hashes: Vec<Range<usize>>) -> Outcome<Option<Stamp>> {
    let places: Vec<usize> = data
        .windows(MAGIC.len())
        .enumerate()
        .filter(|(_, window)| *window == MAGIC)
        .map(|(at, _)| at)
        .collect();
    let Some(place) = places.first().copied() else {
        return Ok(None);
    };
    let (start, loader) = check_shape(tree, &hashes)?;
    if places.len() > 1 {
        return invalid("it is there more than once");
    }
    let Some(at) = place
        .checked_sub(start)
        .filter(|at| at + 64 <= loader.len())
    else {
        return invalid("it is outside the loader");
    };
    let sequence = le32(loader, at + 16);
    if sequence == 0 {
        return invalid("it has no sequence");
    }
    let slot = match loader[at + 20] {
        b'a' => Slot::A,
        b'b' => Slot::B,
        _ => return invalid("it has no slot"),
    };
    let Some(label) = label_of(&loader[at + 21..at + 32]) else {
        return invalid("it has a damaged label");
    };
    let mut blank = loader.to_vec();
    blank[at + 32..at + 64].fill(0);
    let id = hex(&loader[at + 32..at + 64]);
    if sha(&blank) != id {
        return invalid("the id does not belong to the loader");
    }
    let mut ranges = vec![place + 20..place + 21, place + 32..place + 64];
    ranges.extend(hashes);
    Ok(Some(Stamp {
        slot,
        sequence,
        label,
        id,
        ranges,
    }))
}

pub fn inspect_uboot(plan: &Plan, data: &[u8]) -> Outcome<Option<Stamp>> {
    let size = plan.capacity("uboot_a")?;
    if data.len() != size {
        return refuse(format!("The U-Boot file must have exactly {size} bytes."));
    }
    if !is_fit(data) {
        return refuse("The U-Boot file is not a FIT.");
    }
    let read = || {
        Ok((
            anti_rollback(data)?,
            every_configuration_declares(data)?,
            strict_tree(data)?,
        ))
    };
    let (versions, everywhere, tree) = match read() {
        Ok(found) => found,
        Err(stop) => {
            let stop: Stop = stop;
            return damaged(&stop.text);
        }
    };
    if !everywhere || versions.iter().any(|v| *v != plan.anti_rollback_version) {
        return refuse(format!(
            "The U-Boot file must carry anti-rollback version {} in every configuration and no other. A higher one would burn a fuse.",
            plan.anti_rollback_version
        ));
    }
    let hashes = check_hashes(&tree)?;
    read_stamp(data, &tree, hashes)
}

pub fn inspect_single(plan: &Plan, data: &[u8]) -> Outcome<()> {
    match inspect_uboot(plan, data)? {
        None => Ok(()),
        Some(_) => refuse(
            "This U-Boot file is one half of a stamped pair, made for one of the two copies. Choose both files of the pair instead.",
        ),
    }
}

fn masked(data: &[u8], ranges: &[Range<usize>]) -> Vec<u8> {
    let mut copy = data.to_vec();
    for range in ranges {
        copy[range.clone()].fill(0);
    }
    copy
}

pub fn inspect_new_pair(plan: &Plan, first: &[u8], second: &[u8]) -> Outcome<(Stamp, Stamp)> {
    let pair = inspect_pair(plan, first, second)?;
    for data in [first, second] {
        let system = strict_tree(data)?.field(KERNEL, "os").map(|os| os.value);
        if system != Some(&b"linux\0"[..]) {
            return refuse(
                "The U-Boot files do not name linux as their system, so they are no new release.",
            );
        }
    }
    Ok(pair)
}

pub fn inspect_pair(plan: &Plan, first: &[u8], second: &[u8]) -> Outcome<(Stamp, Stamp)> {
    let half = |data: &[u8], slot: Slot| -> Outcome<Stamp> {
        let name = format!("The U-Boot file for copy {}", slot.letter().to_uppercase());
        let Some(found) = inspect_uboot(plan, data)? else {
            return refuse(format!(
                "{name} has no stamp. A pair needs two stamped files."
            ));
        };
        if found.slot != slot {
            return refuse(format!(
                "{name} is stamped for copy {}.",
                found.slot.letter().to_uppercase()
            ));
        }
        Ok(found)
    };
    let (a, b) = (half(first, Slot::A)?, half(second, Slot::B)?);
    if a.sequence != b.sequence || a.label != b.label {
        return refuse("The two U-Boot files are different builds, so they are no pair.");
    }
    if a.ranges != b.ranges || masked(first, &a.ranges) != masked(second, &b.ranges) {
        return refuse(
            "The two U-Boot files differ in more than their stamp, so they are no pair.",
        );
    }
    Ok((a, b))
}
