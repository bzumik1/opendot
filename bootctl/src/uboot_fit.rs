use std::fmt;
use std::ops::Range;

use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::Slot;
use crate::crc::crc32;
use crate::fdt::{self, FdtError, Node, Property, Tree};

pub const LEB: usize = 258_048;
pub const SIZE: usize = 4 * LEB;
pub const LOAD: u32 = 0x44e0_0000;
pub const ANTI_ROLLBACK: u32 = 2;
pub const PAYLOAD_LIMIT: usize = 921_600;
pub const STAMP_MAGIC: [u8; 16] = *b"OpenDot U-Boot 1";
pub const STAMP_LEN: usize = 64;
pub const LABEL_LEN: usize = 11;
const IMAGE_MAGIC: [u8; 4] = *b"ARM\x64";
const TEXT_BASE_AT: usize = 64;
const SLOT_AT: usize = 20;
const LABEL_AT: usize = 21;
const ID_AT: usize = 32;
const ANTI_ROLLBACK_NAME: &str = "anti-rollback-version";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FitError {
    Size(usize),
    Tree(FdtError),
    Padding,
    Layout(&'static str),
    Default,
    AntiRollbackMissing,
    AntiRollbackMisplaced,
    AntiRollback(u32),
    Arch,
    Os,
    Compression,
    Load(Option<u32>),
    Entry(Option<u32>),
    Data,
    Hash(&'static str),
    Payload(&'static str),
    NoStamp,
    ManyStamps,
    Stamp(&'static str),
    Id,
    Keys(&'static str),
}

impl fmt::Display for FitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FitError::Size(size) => write!(f, "the image has {size} B instead of {SIZE} B"),
            FitError::Tree(e) => write!(f, "not a U-Boot FIT: {e}"),
            FitError::Padding => f.write_str("the padding after the FIT is not zero"),
            FitError::Layout(what) => write!(f, "unexpected FIT layout: {what}"),
            FitError::Default => f.write_str("the default configuration is not conf-1"),
            FitError::AntiRollbackMissing => f.write_str("conf-1 has no anti-rollback-version"),
            FitError::AntiRollbackMisplaced => {
                f.write_str("an anti-rollback-version outside conf-1")
            }
            FitError::AntiRollback(found) => {
                write!(
                    f,
                    "anti-rollback-version is {found} instead of {ANTI_ROLLBACK}"
                )
            }
            FitError::Arch => f.write_str("the image is not arm64"),
            FitError::Os => f.write_str("the os of the image is not linux"),
            FitError::Compression => f.write_str("the image is compressed"),
            FitError::Load(found) => write!(f, "wrong load address {found:x?}"),
            FitError::Entry(found) => write!(f, "wrong entry address {found:x?}"),
            FitError::Data => f.write_str("the payload is missing or stored outside the FIT"),
            FitError::Hash(what) => write!(f, "bad image hash: {what}"),
            FitError::Payload(what) => write!(f, "the payload is not an OpenDot U-Boot: {what}"),
            FitError::NoStamp => f.write_str("no OpenDot build stamp"),
            FitError::ManyStamps => f.write_str("more than one OpenDot build stamp"),
            FitError::Stamp(what) => write!(f, "bad build stamp: {what}"),
            FitError::Id => f.write_str("the build id does not match the payload"),
            FitError::Keys(what) => write!(f, "bad FIT verification keys: {what}"),
        }
    }
}

impl std::error::Error for FitError {}

impl From<FdtError> for FitError {
    fn from(e: FdtError) -> FitError {
        FitError::Tree(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub at: usize,
    pub sequence: u32,
    pub slot: Slot,
    pub label: String,
    pub id: [u8; 32],
}

fn is_label(label: &str) -> bool {
    (1..=LABEL_LEN).contains(&label.len())
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn only_stamp(bytes: &[u8]) -> Result<usize, FitError> {
    let mut found = bytes
        .windows(STAMP_MAGIC.len())
        .enumerate()
        .filter(|(_, window)| *window == STAMP_MAGIC)
        .map(|(at, _)| at);
    let at = found.next().ok_or(FitError::NoStamp)?;
    if found.next().is_some() {
        return Err(FitError::ManyStamps);
    }
    if at + STAMP_LEN > bytes.len() {
        return Err(FitError::Stamp("cut"));
    }
    Ok(at)
}

impl Stamp {
    pub fn find(bytes: &[u8]) -> Result<Stamp, FitError> {
        let at = only_stamp(bytes)?;
        let raw = &bytes[at..at + STAMP_LEN];
        let slot = match raw[SLOT_AT] {
            b'a' => Slot::A,
            b'b' => Slot::B,
            _ => return Err(FitError::Stamp("slot")),
        };
        let label = &raw[LABEL_AT..ID_AT];
        let len = label.iter().position(|&b| b == 0).unwrap_or(LABEL_LEN);
        let text = std::str::from_utf8(&label[..len]).unwrap_or("");
        if !is_label(text) || label[len..].iter().any(|&b| b != 0) {
            return Err(FitError::Stamp("label"));
        }
        let id: [u8; 32] = raw[ID_AT..].try_into().unwrap();
        if id == [0; 32] {
            return Err(FitError::Stamp("the build id is not set"));
        }
        Ok(Stamp {
            at,
            sequence: u32::from_le_bytes(raw[16..20].try_into().unwrap()),
            slot,
            label: text.to_owned(),
            id,
        })
    }
}

fn slot_byte(slot: Slot) -> u8 {
    match slot {
        Slot::A => b'a',
        Slot::B => b'b',
    }
}

pub fn build_id(payload: &[u8], stamp_at: usize) -> [u8; 32] {
    let id = stamp_at + ID_AT..stamp_at + STAMP_LEN;
    let mut hash = Sha256::new();
    hash.update(&payload[..id.start]);
    hash.update([0; 32]);
    hash.update(&payload[id.end..]);
    hash.finalize().into()
}

fn seal(payload: &mut [u8], at: usize, slot: Slot) -> [u8; 32] {
    payload[at + SLOT_AT] = slot_byte(slot);
    let id = build_id(payload, at);
    payload[at + ID_AT..at + STAMP_LEN].copy_from_slice(&id);
    id
}

pub fn stamp(
    payload: &mut [u8],
    slot: Slot,
    sequence: u32,
    label: &str,
) -> Result<[u8; 32], FitError> {
    if sequence == 0 {
        return Err(FitError::Stamp("sequence 0"));
    }
    if !is_label(label) {
        return Err(FitError::Stamp("label"));
    }
    let at = only_stamp(payload)?;
    if payload[at + STAMP_MAGIC.len()..at + STAMP_LEN]
        .iter()
        .any(|&b| b != 0)
    {
        return Err(FitError::Stamp("already set"));
    }
    payload[at + 16..at + SLOT_AT].copy_from_slice(&sequence.to_le_bytes());
    payload[at + LABEL_AT..at + LABEL_AT + label.len()].copy_from_slice(label.as_bytes());
    Ok(seal(payload, at, slot))
}

fn digest(algo: &str, payload: &[u8]) -> Option<Vec<u8>> {
    match algo {
        "sha256" => Some(Sha256::digest(payload).to_vec()),
        "sha1" => Some(Sha1::digest(payload).to_vec()),
        "crc32" => Some(crc32(payload).to_be_bytes().to_vec()),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fit {
    pub payload: Range<usize>,
    pub stamp: Stamp,
    pub sha256: [u8; 32],
    pub keys: [u8; 32],
    hashes: Vec<(Range<usize>, String)>,
}

fn only_child<'t, 'a>(
    node: &'t Node<'a>,
    name: &str,
    what: &'static str,
) -> Result<&'t Node<'a>, FitError> {
    match node.children.as_slice() {
        [child] if child.name == name => Ok(child),
        _ => Err(FitError::Layout(what)),
    }
}

fn anti_rollback(root: &Node<'_>, conf: &Node<'_>) -> Result<(), FitError> {
    let mut count = 0;
    root.walk(&mut |node| {
        count += node
            .properties
            .iter()
            .filter(|p| p.name == ANTI_ROLLBACK_NAME)
            .count();
    });
    match (conf.value(ANTI_ROLLBACK_NAME), count) {
        (None, 0) => Err(FitError::AntiRollbackMissing),
        (None, _) | (Some(_), 2..) => Err(FitError::AntiRollbackMisplaced),
        (Some(_), _) => match conf.cell(ANTI_ROLLBACK_NAME) {
            Some(ANTI_ROLLBACK) => Ok(()),
            Some(other) => Err(FitError::AntiRollback(other)),
            None => Err(FitError::Layout("anti-rollback-version is not one cell")),
        },
    }
}

fn check_code(payload: &[u8]) -> Result<(), FitError> {
    if payload.len() > PAYLOAD_LIMIT {
        return Err(FitError::Payload("too large"));
    }
    if payload.len() < TEXT_BASE_AT + 8 {
        return Err(FitError::Payload("too small"));
    }
    let branch = u32::from_le_bytes(payload[..4].try_into().unwrap());
    let words = (branch & 0x03ff_ffff) as usize;
    if branch >> 26 != 0b00_0101
        || words >= 1 << 25
        || !(TEXT_BASE_AT + 8..payload.len()).contains(&(words * 4))
    {
        return Err(FitError::Payload("no entry branch"));
    }
    if payload[56..60] != IMAGE_MAGIC {
        return Err(FitError::Payload("no arm64 image header"));
    }
    if payload[TEXT_BASE_AT..TEXT_BASE_AT + 8] != u64::from(LOAD).to_le_bytes() {
        return Err(FitError::Payload("wrong text base"));
    }
    Ok(())
}

fn verification_keys(payload: &[u8]) -> Result<[u8; 32], FitError> {
    let mut found = None;
    for at in (0..payload.len().saturating_sub(4)).step_by(4) {
        if payload[at..at + 4] != fdt::MAGIC.to_be_bytes() {
            continue;
        }
        let Ok(tree) = Tree::parse(&payload[at..]) else {
            continue;
        };
        let Some(signature) = tree.root.child("signature") else {
            continue;
        };
        if found.is_some() {
            return Err(FitError::Keys("more than one control device tree"));
        }
        if at + tree.total != payload.len() {
            return Err(FitError::Keys(
                "the control device tree is not at the end of the payload",
            ));
        }
        if signature.children.is_empty() {
            return Err(FitError::Keys("none"));
        }
        let mut lines = Vec::new();
        signature.walk(&mut |node| {
            for property in &node.properties {
                let mut line = Vec::new();
                for part in [
                    node.name.as_bytes(),
                    property.name.as_bytes(),
                    property.value,
                ] {
                    line.extend_from_slice(&(part.len() as u32).to_be_bytes());
                    line.extend_from_slice(part);
                }
                lines.push(line);
            }
        });
        lines.sort();
        let mut hash = Sha256::new();
        for line in &lines {
            hash.update(line);
        }
        found = Some(hash.finalize().into());
    }
    found.ok_or(FitError::Keys("no control device tree with /signature"))
}

pub fn require_linux(image: &[u8]) -> Result<(), FitError> {
    let tree = Tree::parse(image)?;
    let images = tree.root.child("images");
    let os = images
        .and_then(|i| i.child("kernel-1"))
        .and_then(|k| k.text("os"));
    match os {
        Some("linux") => Ok(()),
        _ => Err(FitError::Os),
    }
}

impl Fit {
    pub fn open(image: &[u8]) -> Result<Fit, FitError> {
        if image.len() != SIZE {
            return Err(FitError::Size(image.len()));
        }
        let tree = Tree::parse(image)?;
        if image[tree.total..].iter().any(|&b| b != 0) {
            return Err(FitError::Padding);
        }
        let root = &tree.root;
        if !matches!(root.children.as_slice(), [i, c] if i.name == "images" && c.name == "configurations")
        {
            return Err(FitError::Layout(
                "the root does not hold images and configurations",
            ));
        }
        let configurations = root.child("configurations").unwrap();
        if configurations.text("default") != Some("conf-1") {
            return Err(FitError::Default);
        }
        let conf = only_child(
            configurations,
            "conf-1",
            "conf-1 is not the only configuration",
        )?;
        anti_rollback(root, conf)?;
        if !conf.children.is_empty()
            || conf.text("kernel") != Some("kernel-1")
            || ["fdt", "ramdisk", "firmware", "loadables", "script", "fpga"]
                .iter()
                .any(|name| conf.value(name).is_some())
        {
            return Err(FitError::Layout("conf-1 is not just kernel-1"));
        }
        let kernel = only_child(
            root.child("images").unwrap(),
            "kernel-1",
            "kernel-1 is not the only image",
        )?;
        if kernel.text("arch") != Some("arm64") {
            return Err(FitError::Arch);
        }
        if kernel.text("compression") != Some("none") {
            return Err(FitError::Compression);
        }
        if kernel.cell("load") != Some(LOAD) {
            return Err(FitError::Load(kernel.cell("load")));
        }
        if kernel.cell("entry") != Some(LOAD) {
            return Err(FitError::Entry(kernel.cell("entry")));
        }
        if ["data-offset", "data-position", "data-size"]
            .iter()
            .any(|name| kernel.value(name).is_some())
        {
            return Err(FitError::Data);
        }
        let data = kernel
            .properties
            .iter()
            .find(|p| p.name == "data")
            .ok_or(FitError::Data)?;
        if kernel.children.is_empty() {
            return Err(FitError::Hash("none"));
        }
        let mut hashes = Vec::new();
        for node in &kernel.children {
            if !node.name.starts_with("hash") || !node.children.is_empty() {
                return Err(FitError::Layout("kernel-1 holds more than hashes"));
            }
            let algo = node.text("algo").ok_or(FitError::Hash("no algorithm"))?;
            let want = digest(algo, data.value).ok_or(FitError::Hash("unknown algorithm"))?;
            let value = node
                .properties
                .iter()
                .find(|p| p.name == "value")
                .ok_or(FitError::Hash("no value"))?;
            if value.value != want {
                return Err(FitError::Hash("mismatch"));
            }
            hashes.push((value.at..value.at + want.len(), algo.to_owned()));
        }
        check_code(data.value)?;
        if only_stamp(image)? < data.at {
            return Err(FitError::Stamp("outside the payload"));
        }
        let stamp = Stamp::find(data.value).map_err(|e| match e {
            FitError::NoStamp => FitError::Stamp("outside the payload"),
            other => other,
        })?;
        if stamp.sequence == 0 {
            return Err(FitError::Stamp("sequence 0"));
        }
        if build_id(data.value, stamp.at) != stamp.id {
            return Err(FitError::Id);
        }
        Ok(Fit {
            payload: data.at..data.at + data.value.len(),
            keys: verification_keys(data.value)?,
            stamp,
            sha256: Sha256::digest(image).into(),
            hashes,
        })
    }

    pub fn variant(&self, image: &[u8], slot: Slot) -> Result<Vec<u8>, FitError> {
        if Sha256::digest(image)[..] != self.sha256 {
            return Err(FitError::Stamp("not the image that was opened"));
        }
        let mut out = image.to_vec();
        seal(&mut out[self.payload.clone()], self.stamp.at, slot);
        for (at, algo) in &self.hashes {
            let value = digest(algo, &out[self.payload.clone()])
                .ok_or(FitError::Hash("unknown algorithm"))?;
            out[at.clone()].copy_from_slice(&value);
        }
        Fit::open(&out)?;
        Ok(out)
    }

    pub fn same_build(&self, image: &[u8], other: &[u8]) -> bool {
        self.variant(image, self.stamp.slot.other())
            .is_ok_and(|v| v == other)
    }
}

fn padded(fit: Vec<u8>) -> Result<Vec<u8>, FitError> {
    if fit.len() > SIZE {
        return Err(FitError::Size(fit.len()));
    }
    let mut image = fit;
    image.resize(SIZE, 0);
    Fit::open(&image)?;
    Ok(image)
}

fn cells(name: &'static str, value: &'static [u8]) -> Property<'static> {
    Property { name, value, at: 0 }
}

const LOAD_BYTES: [u8; 4] = LOAD.to_be_bytes();
const ANTI_ROLLBACK_BYTES: [u8; 4] = ANTI_ROLLBACK.to_be_bytes();

pub fn plain_template() -> Vec<u8> {
    let hash = Node {
        name: "hash-1",
        properties: vec![cells("value", &[0; 32]), cells("algo", b"sha256\0")],
        children: vec![],
    };
    let kernel = Node {
        name: "kernel-1",
        properties: vec![
            cells("description", b"OpenDot U-Boot\0"),
            cells("data", b""),
            cells("type", b"kernel\0"),
            cells("arch", b"arm64\0"),
            cells("os", b"linux\0"),
            cells("compression", b"none\0"),
            cells("load", &LOAD_BYTES),
            cells("entry", &LOAD_BYTES),
        ],
        children: vec![hash],
    };
    let conf = Node {
        name: "conf-1",
        properties: vec![
            cells("description", b"cannoli\0"),
            cells("kernel", b"kernel-1\0"),
            cells(ANTI_ROLLBACK_NAME, &ANTI_ROLLBACK_BYTES),
        ],
        children: vec![],
    };
    fdt::write(&Node {
        name: "",
        properties: vec![
            cells("timestamp", &[0; 4]),
            cells("description", b"OpenDot U-Boot fitImage\0"),
            cells("#address-cells", &[0, 0, 0, 1]),
        ],
        children: vec![
            Node {
                name: "images",
                properties: vec![],
                children: vec![kernel],
            },
            Node {
                name: "configurations",
                properties: vec![cells("default", b"conf-1\0")],
                children: vec![conf],
            },
        ],
    })
}

fn set<'a>(node: &mut Node<'a>, name: &str, value: &'a [u8]) -> bool {
    match node.properties.iter_mut().find(|p| p.name == name) {
        Some(property) => {
            property.value = value;
            true
        }
        None => false,
    }
}

pub fn pack(template: &[u8], payload: &[u8], timestamp: u32) -> Result<Vec<u8>, FitError> {
    let tree = Tree::parse(template)?;
    let mut root = tree.root;
    let timestamp = timestamp.to_be_bytes();
    set(&mut root, "timestamp", &timestamp);
    let kernel = root
        .children
        .iter_mut()
        .find(|n| n.name == "images")
        .and_then(|n| n.children.iter_mut().find(|n| n.name == "kernel-1"))
        .ok_or(FitError::Layout("the template has no kernel-1"))?;
    if !set(kernel, "data", payload) {
        return Err(FitError::Data);
    }
    let values: Vec<Vec<u8>> = kernel
        .children
        .iter()
        .map(|node| {
            digest(node.text("algo").unwrap_or(""), payload)
                .ok_or(FitError::Hash("unknown algorithm"))
        })
        .collect::<Result<_, _>>()?;
    for (node, value) in kernel.children.iter_mut().zip(&values) {
        if !set(node, "value", value) {
            return Err(FitError::Hash("no value"));
        }
    }
    padded(fdt::write(&root))
}

pub mod sample {
    use super::*;

    pub fn payload(len: usize, seed: u8, key: &[u8]) -> Vec<u8> {
        let control = fdt::write(&Node {
            name: "",
            properties: vec![],
            children: vec![Node {
                name: "signature",
                properties: vec![],
                children: vec![Node {
                    name: "key-sample",
                    properties: vec![Property {
                        name: "rsa,modulus",
                        value: key,
                        at: 0,
                    }],
                    children: vec![],
                }],
            }],
        });
        let mut out = vec![seed; len.max(4096) / 4 * 4];
        out[..4].copy_from_slice(&(0x1400_0000u32 | 0x100).to_le_bytes());
        out[56..60].copy_from_slice(&IMAGE_MAGIC);
        out[TEXT_BASE_AT..TEXT_BASE_AT + 8].copy_from_slice(&u64::from(LOAD).to_le_bytes());
        out[2048..2048 + STAMP_LEN].fill(0);
        out[2048..2048 + STAMP_MAGIC.len()].copy_from_slice(&STAMP_MAGIC);
        out.extend_from_slice(&control);
        out
    }

    pub fn image(slot: Slot, sequence: u32, label: &str, seed: u8, key: &[u8]) -> Vec<u8> {
        let mut payload = payload(600_000, seed, key);
        stamp(&mut payload, slot, sequence, label).unwrap();
        pack(&plain_template(), &payload, 1_700_000_000).unwrap()
    }

    pub fn with_os(image: &[u8], os: &[u8]) -> Vec<u8> {
        let mut root = Tree::parse(image).unwrap().root;
        let images = root.children.iter_mut().find(|n| n.name == "images");
        assert!(set(&mut images.unwrap().children[0], "os", os));
        padded(fdt::write(&root)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Vec<u8> {
        sample::image(Slot::B, 7, "2026.10-1", 0x5a, b"key one")
    }

    fn rebuilt(change: impl Fn(&mut Node<'_>)) -> Result<Fit, FitError> {
        let image = good();
        let mut root = Tree::parse(&image).unwrap().root;
        change(&mut root);
        let mut out = fdt::write(&root);
        assert!(out.len() <= SIZE);
        out.resize(SIZE, 0);
        Fit::open(&out)
    }

    fn at<'t, 'a>(root: &'t mut Node<'a>, path: &[&str]) -> &'t mut Node<'a> {
        path.iter().fold(root, |node, name| {
            node.children.iter_mut().find(|c| c.name == *name).unwrap()
        })
    }

    #[test]
    fn the_shared_example_is_read_as_written() {
        let fields: Vec<&str> = include_str!("uboot_stamp.txt").split_whitespace().collect();
        let [raw, sequence, slot, label, id] = fields[..] else {
            panic!("{fields:?}");
        };
        let raw = crate::identity::unhex::<STAMP_LEN>(raw).unwrap();
        let found = Stamp::find(&raw).unwrap();
        assert_eq!(found.sequence.to_string(), sequence);
        assert_eq!(found.slot.letter().to_string(), slot);
        assert_eq!(found.label, label);
        assert_eq!(crate::identity::hex(&found.id), id);
    }

    const KERNEL: [&str; 2] = ["images", "kernel-1"];
    const CONF: [&str; 2] = ["configurations", "conf-1"];

    fn with(path: &[&str], name: &str, value: &'static [u8]) -> Result<Fit, FitError> {
        rebuilt(|root| assert!(set(at(root, path), name, value)))
    }

    fn without(path: &[&str], name: &str) -> Result<Fit, FitError> {
        rebuilt(|root| at(root, path).properties.retain(|p| p.name != name))
    }

    #[test]
    fn a_packed_image_opens() {
        let image = good();
        let fit = Fit::open(&image).unwrap();
        assert_eq!(image.len(), SIZE);
        assert_eq!(fit.stamp.sequence, 7);
        assert_eq!(fit.stamp.slot, Slot::B);
        assert_eq!(fit.stamp.label, "2026.10-1");
        assert_eq!(rebuilt(|_| ()).unwrap().stamp, fit.stamp);
        let packed = pack(&image, &image[fit.payload.clone()], 1_700_000_000).unwrap();
        assert_eq!(packed, image);
    }

    #[test]
    fn a_packed_image_names_linux_and_one_that_names_u_boot_still_opens() {
        let image = good();
        let tree = Tree::parse(&image).unwrap();
        let kernel = tree.root.child("images").unwrap().child("kernel-1");
        assert_eq!(kernel.unwrap().text("os"), Some("linux"));
        let installed = sample::with_os(&image, b"u-boot\0");
        assert_ne!(installed, image);
        let fit = Fit::open(&installed).unwrap();
        assert_eq!(fit.stamp, Fit::open(&image).unwrap().stamp);
        assert_eq!(sample::with_os(&installed, b"linux\0"), image);
    }

    #[test]
    fn only_linux_is_the_os_of_a_new_image() {
        let image = good();
        assert_eq!(require_linux(&image), Ok(()));
        for os in [
            &b"u-boot\0"[..],
            b"linux",
            b"Linux\0",
            b"linux\0\0",
            b"\0",
            b"",
        ] {
            let other = sample::with_os(&image, os);
            assert_eq!(require_linux(&other), Err(FitError::Os), "{os:?}");
        }
        let mut root = Tree::parse(&image).unwrap().root;
        let images = root.children.iter_mut().find(|n| n.name == "images");
        let kernel = &mut images.unwrap().children[0];
        kernel.properties.retain(|p| p.name != "os");
        assert_eq!(require_linux(&fdt::write(&root)), Err(FitError::Os));
        assert!(require_linux(&image[4..]).is_err());
    }

    #[test]
    fn only_anti_rollback_version_two_is_accepted() {
        for (value, found) in [
            (&[0, 0, 0, 0], 0u32),
            (&[0, 0, 0, 1], 1),
            (&[0, 0, 0, 3], 3),
            (&[2, 0, 0, 0], 0x0200_0000),
            (&[0xff, 0xff, 0xff, 0xff], u32::MAX),
        ] {
            assert_eq!(
                with(&CONF, ANTI_ROLLBACK_NAME, value),
                Err(FitError::AntiRollback(found))
            );
        }
        assert!(with(&CONF, ANTI_ROLLBACK_NAME, &[0, 0, 0, 2]).is_ok());
        assert_eq!(
            without(&CONF, ANTI_ROLLBACK_NAME),
            Err(FitError::AntiRollbackMissing)
        );
        for value in [&[][..], &[2], &[0, 0, 0, 0, 0, 0, 0, 2], &[0, 0, 0, 2, 0]] {
            assert!(matches!(
                with(&CONF, ANTI_ROLLBACK_NAME, value),
                Err(FitError::Layout(_))
            ));
        }
        for path in [&[][..], &["images"], &KERNEL, &["configurations"]] {
            for keep in [false, true] {
                assert_eq!(
                    rebuilt(|root| {
                        if !keep {
                            at(root, &CONF)
                                .properties
                                .retain(|p| p.name != ANTI_ROLLBACK_NAME);
                        }
                        at(root, path)
                            .properties
                            .push(cells(ANTI_ROLLBACK_NAME, &ANTI_ROLLBACK_BYTES));
                    }),
                    Err(FitError::AntiRollbackMisplaced)
                );
            }
        }
    }

    #[test]
    fn wrong_image_fields_are_refused() {
        assert_eq!(with(&KERNEL, "arch", b"arm\0"), Err(FitError::Arch));
        assert_eq!(with(&KERNEL, "arch", b"arm64"), Err(FitError::Arch));
        assert_eq!(without(&KERNEL, "arch"), Err(FitError::Arch));
        for value in [&b"gzip\0"[..], b"lzma\0", b"none", b"none\0gzip\0"] {
            assert_eq!(
                with(&KERNEL, "compression", value),
                Err(FitError::Compression)
            );
        }
        assert_eq!(
            with(&KERNEL, "load", &[0x44, 0xe0, 0, 4]),
            Err(FitError::Load(Some(0x44e0_0004)))
        );
        assert_eq!(
            with(&KERNEL, "entry", &[0x40, 0, 0, 0]),
            Err(FitError::Entry(Some(0x4000_0000)))
        );
        assert_eq!(without(&KERNEL, "load"), Err(FitError::Load(None)));
        assert_eq!(without(&KERNEL, "entry"), Err(FitError::Entry(None)));
        assert_eq!(without(&KERNEL, "data"), Err(FitError::Data));
        assert_eq!(
            rebuilt(|root| at(root, &KERNEL)
                .properties
                .push(cells("data-offset", &[0; 4]))),
            Err(FitError::Data)
        );
    }

    #[test]
    fn wrong_configurations_and_images_are_refused() {
        assert_eq!(
            with(&["configurations"], "default", b"conf-2\0"),
            Err(FitError::Default)
        );
        assert_eq!(
            without(&["configurations"], "default"),
            Err(FitError::Default)
        );
        assert!(matches!(
            with(&CONF, "kernel", b"kernel-2\0"),
            Err(FitError::Layout(_))
        ));
        for name in ["fdt", "firmware", "loadables", "ramdisk"] {
            assert!(matches!(
                rebuilt(|root| at(root, &CONF).properties.push(Property {
                    name: ["fdt", "firmware", "loadables", "ramdisk"]
                        .into_iter()
                        .find(|n| *n == name)
                        .unwrap(),
                    value: b"kernel-1\0",
                    at: 0
                })),
                Err(FitError::Layout(_))
            ));
        }
        for (path, name) in [
            (&["images"][..], "kernel-2"),
            (&["configurations"], "conf-2"),
            (&[], "extra"),
            (&KERNEL, "signature-1"),
            (&CONF, "signature-1"),
        ] {
            assert!(matches!(
                rebuilt(|root| at(root, path).children.push(Node {
                    name: ["kernel-2", "conf-2", "extra", "signature-1"]
                        .into_iter()
                        .find(|n| *n == name)
                        .unwrap(),
                    ..Node::default()
                })),
                Err(FitError::Layout(_))
            ));
        }
    }

    #[test]
    fn hashes_must_exist_and_match() {
        let hash = ["images", "kernel-1", "hash-1"];
        assert_eq!(
            with(&hash, "value", &[0; 32]),
            Err(FitError::Hash("mismatch"))
        );
        assert_eq!(
            with(&hash, "algo", b"md5\0"),
            Err(FitError::Hash("unknown algorithm"))
        );
        assert_eq!(without(&hash, "value"), Err(FitError::Hash("no value")));
        assert_eq!(without(&hash, "algo"), Err(FitError::Hash("no algorithm")));
        assert_eq!(
            rebuilt(|root| at(root, &KERNEL).children.clear()),
            Err(FitError::Hash("none"))
        );
    }

    #[test]
    fn a_template_keeps_its_structure_with_every_known_hash() {
        let plain = plain_template();
        let mut root = Tree::parse(&plain).unwrap().root;
        at(&mut root, &KERNEL).children = [("hash-1", &b"crc32\0"[..]), ("hash-2", b"sha1\0")]
            .into_iter()
            .map(|(name, algo)| Node {
                name,
                properties: vec![cells("algo", algo), cells("value", b"")],
                children: vec![],
            })
            .collect();
        let template = fdt::write(&root);
        let mut payload = sample::payload(100_000, 3, b"key");
        stamp(&mut payload, Slot::B, 1, "x").unwrap();
        let image = pack(&template, &payload, 5).unwrap();
        let tree = Tree::parse(&image).unwrap();
        let kernel = tree
            .root
            .child("images")
            .unwrap()
            .child("kernel-1")
            .unwrap();
        assert_eq!(
            kernel.child("hash-1").unwrap().value("value").unwrap(),
            crc32(&payload).to_be_bytes()
        );
        assert_eq!(
            kernel
                .child("hash-2")
                .unwrap()
                .value("value")
                .unwrap()
                .len(),
            20
        );
        let fit = Fit::open(&image).unwrap();
        let a = fit.variant(&image, Slot::A).unwrap();
        assert!(Fit::open(&a).unwrap().same_build(&a, &image));
    }

    #[test]
    fn raw_loaders_and_wrong_sizes_are_refused() {
        let mut raw = sample::payload(600_000, 1, b"key");
        stamp(&mut raw, Slot::B, 1, "raw").unwrap();
        assert_eq!(Fit::open(&raw), Err(FitError::Size(raw.len())));
        raw.resize(SIZE, 0);
        assert_eq!(
            Fit::open(&raw),
            Err(FitError::Tree(FdtError("not a device tree")))
        );
        let image = good();
        assert!(matches!(
            Fit::open(&image[..SIZE - 1]),
            Err(FitError::Size(_))
        ));
        let mut long = image.clone();
        long.push(0);
        assert_eq!(Fit::open(&long), Err(FitError::Size(SIZE + 1)));
        let mut dirty = image;
        dirty[SIZE - 1] = 1;
        assert_eq!(Fit::open(&dirty), Err(FitError::Padding));
        for len in [PAYLOAD_LIMIT, SIZE] {
            let mut payload = sample::payload(len, 1, b"key");
            stamp(&mut payload, Slot::B, 1, "big").unwrap();
            assert!(pack(&plain_template(), &payload, 0).is_err());
        }
        for empty in [vec![0; SIZE], vec![0xff; SIZE]] {
            assert!(Fit::open(&empty).is_err());
        }
    }

    fn packed(change: impl Fn(&mut Vec<u8>)) -> Result<Fit, FitError> {
        let mut payload = sample::payload(100_000, 9, b"key");
        change(&mut payload);
        let _ = stamp(&mut payload, Slot::B, 4, "x");
        pack(&plain_template(), &payload, 0).and_then(|image| Fit::open(&image))
    }

    #[test]
    fn payloads_that_are_not_this_loader_are_refused() {
        assert!(packed(|_| ()).is_ok());
        assert_eq!(
            packed(|p| p[3] = 0),
            Err(FitError::Payload("no entry branch"))
        );
        assert_eq!(
            packed(|p| p[..4].copy_from_slice(&0x1700_0000u32.to_le_bytes())),
            Err(FitError::Payload("no entry branch"))
        );
        assert_eq!(
            packed(|p| p[57] = 0),
            Err(FitError::Payload("no arm64 image header"))
        );
        assert_eq!(
            packed(|p| p[67] = 0x40),
            Err(FitError::Payload("wrong text base"))
        );
        assert_eq!(packed(|p| p[2048] = 0), Err(FitError::NoStamp));
        assert_eq!(
            packed(|p| p[8192..8208].copy_from_slice(&STAMP_MAGIC)),
            Err(FitError::ManyStamps)
        );
        assert_eq!(
            packed(|p| p[2048 + 40] = 1),
            Err(FitError::Stamp("slot")),
            "a half-set stamp is not completed"
        );
        assert_eq!(
            packed(|p| p.truncate(100_000)),
            Err(FitError::Keys("no control device tree with /signature"))
        );
        assert!(matches!(
            packed(|p| p.extend_from_slice(&[0; 4])),
            Err(FitError::Keys(_))
        ));
        assert!(matches!(
            packed(|p| p.extend_from_within(100_000..)),
            Err(FitError::Keys(_))
        ));
    }

    #[test]
    fn the_id_covers_every_byte_of_the_payload() {
        let mut payload = sample::payload(5_000, 2, b"key");
        let id = stamp(&mut payload, Slot::B, 9, "2026.10").unwrap();
        let at = Stamp::find(&payload).unwrap().at;
        assert_eq!(build_id(&payload, at), id);
        for byte in 0..payload.len() {
            let mut other = payload.clone();
            other[byte] ^= 1;
            let same = (at + ID_AT..at + STAMP_LEN).contains(&byte);
            assert_eq!(build_id(&other, at) == id, same, "{byte}");
        }
    }

    #[test]
    fn a_changed_payload_byte_is_refused() {
        let image = good();
        let fit = Fit::open(&image).unwrap();
        for at in fit.payload.clone().step_by(9973) {
            let mut bad = image.clone();
            bad[at] ^= 0x10;
            assert!(Fit::open(&bad).is_err(), "{at}");
        }
    }

    #[test]
    fn stamping_is_strict() {
        let clean = sample::payload(5_000, 2, b"key");
        assert!(stamp(&mut clean.clone(), Slot::B, 0, "x").is_err());
        for label in ["", "twelve-chars", "a b", "a\n", "é"] {
            assert!(
                stamp(&mut clean.clone(), Slot::B, 1, label).is_err(),
                "{label:?}"
            );
        }
        let mut twice = clean.clone();
        stamp(&mut twice, Slot::B, 1, "eleven.char").unwrap();
        assert_eq!(Stamp::find(&twice).unwrap().label, "eleven.char");
        assert_eq!(
            stamp(&mut twice, Slot::B, 2, "x"),
            Err(FitError::Stamp("already set"))
        );
    }

    #[test]
    fn the_other_slot_gets_the_same_build_with_its_own_id() {
        let b = good();
        let fit_b = Fit::open(&b).unwrap();
        let a = fit_b.variant(&b, Slot::A).unwrap();
        let fit_a = Fit::open(&a).unwrap();
        assert_eq!(fit_a.stamp.slot, Slot::A);
        assert_eq!(fit_a.stamp.sequence, fit_b.stamp.sequence);
        assert_eq!(fit_a.stamp.label, fit_b.stamp.label);
        assert_ne!(fit_a.stamp.id, fit_b.stamp.id);
        assert_eq!(fit_a.keys, fit_b.keys);
        assert_eq!(fit_a.variant(&a, Slot::B).unwrap(), b);
        assert_eq!(fit_b.variant(&b, Slot::B).unwrap(), b);
        let stamp_at = fit_b.payload.start + fit_b.stamp.at;
        for (at, _) in a.iter().zip(&b).enumerate().filter(|(_, (x, y))| x != y) {
            let in_stamp =
                at == stamp_at + SLOT_AT || (stamp_at + ID_AT..stamp_at + STAMP_LEN).contains(&at);
            assert!(in_stamp || fit_b.hashes.iter().any(|(value, _)| value.contains(&at)));
        }
        assert!(fit_b.same_build(&b, &a) && fit_a.same_build(&a, &b));
        assert!(!fit_b.same_build(&b, &b));
        let other = sample::image(Slot::A, 7, "2026.10-1", 0x5b, b"key one");
        assert!(!fit_b.same_build(&b, &other));
        assert!(fit_b.variant(&other, Slot::A).is_err());
    }

    #[test]
    fn keys_are_compared_by_value() {
        let one = Fit::open(&good()).unwrap();
        let same = Fit::open(&sample::image(Slot::B, 8, "x", 1, b"key one")).unwrap();
        let other = Fit::open(&sample::image(Slot::B, 8, "x", 1, b"key two")).unwrap();
        assert_eq!(one.keys, same.keys);
        assert_ne!(one.keys, other.keys);
    }
}
