use crate::api::Outcome;
use crate::core::backup::{ecc_offsets, part_path, ubi_source, verify_backup};
use crate::core::bl2::{First, first_copy};
use crate::core::bytes::{self, be32, crc_raw, sha};
use crate::core::fdt::anti_rollback;
use crate::core::journal::Manifest;
use crate::core::plan::Plan;
use crate::core::store::Store;
use crate::core::ubi::{Geometry, RawSource, UbiMap, choose_blocks};
use sha2::Digest as _;
use std::collections::{BTreeMap, BTreeSet};

const TABLE_ID: u32 = 0x7fff_efff;
const TABLE_LEBS: usize = 2;
const TABLE: &str = "volume-table";
const WHOLE: &str = "flash";
pub const UNNAMED: &str = "unnamed-data";
const UNREAD: &str = "unread-block";
const RECORD: usize = 172;
const RECORDS: usize = 128;
const VID_AT: usize = 2048;
const BL2_MTDS: [u32; 4] = [0, 2, 4, 6];
const TWINS: [(&str, &str, &str); 3] = [
    ("tee", "tee1", "tee2"),
    ("scp", "scp_a", "scp_b"),
    ("mcupm", "mcupm_a", "mcupm_b"),
];
const STAMPED: [&str; 4] = ["uboot_a", "uboot_b", "tee1", "tee2"];
const UNCHECKED: &str = "not checked, the volume table is not the one of this Echo";
const UNSOUND: &str = "cannot be read soundly from the backup";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Check {
    pub id: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub checks: Vec<Check>,
    pub fingerprint: Option<String>,
    pub unclear: Vec<String>,
}

impl Identity {
    pub fn known(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|check| check.ok)
    }
}

#[derive(Clone, Copy)]
struct Block {
    peb: usize,
    sqnum: u64,
    whole: bool,
}

struct Flash<'a> {
    geometry: Geometry,
    source: &'a dyn RawSource,
    copies: BTreeMap<(u32, u32), Block>,
    doubled: BTreeSet<(u32, u32)>,
    damaged: BTreeSet<usize>,
    nameless: BTreeSet<&'static str>,
}

fn data_of(geometry: &Geometry, raw: &[u8]) -> Vec<u8> {
    raw.chunks(geometry.raw_page())
        .flat_map(|page| &page[..geometry.page.min(page.len())])
        .copied()
        .collect()
}

fn nameless(data: &[u8], data_at: usize, unread: [bool; 2]) -> Option<&'static str> {
    let blank = |part: &[u8]| part.iter().all(|byte| *byte == 0xff);
    let counted = data[..5] == *b"UBI#\x01" && crc_raw(&data[..60]) == be32(data, 60);
    let [header_unread, data_unread] = unread;
    let empty = !data_unread && blank(&data[data_at..]);
    let used = header_unread || counted && !blank(&data[VID_AT..VID_AT + 64]);
    if empty || !used {
        None
    } else if counted && !data_unread {
        Some(UNNAMED)
    } else {
        Some(UNREAD)
    }
}

impl<'a> Flash<'a> {
    fn scan(plan: &Plan, source: &'a dyn RawSource, ecc: &[u64]) -> Outcome<Flash<'a>> {
        let geometry = Geometry::of(plan);
        let data_at = geometry.peb - geometry.leb;
        let mut copies: BTreeMap<(u32, u32), Block> = BTreeMap::new();
        let mut numbers = BTreeSet::new();
        let mut doubled = BTreeSet::new();
        let mut nameless_blocks = BTreeSet::new();
        let unread = |peb: usize, from: usize, to: usize| {
            let start = (peb * geometry.peb) as u64;
            let area = start + from as u64..start + to as u64;
            ecc.iter().any(|offset| area.contains(offset))
        };
        for peb in 0..source.pebs() {
            let raw = source.read(peb as u64 * geometry.raw_peb() as u64, geometry.raw_peb())?;
            let data = data_of(&geometry, &raw);
            let head = &data[VID_AT..VID_AT + 64];
            if head[..5] != *b"UBI!\x01" || crc_raw(&head[..60]) != be32(head, 60) {
                let errors = [unread(peb, 0, data_at), unread(peb, data_at, geometry.peb)];
                nameless_blocks.extend(nameless(&data, data_at, errors));
                continue;
            }
            let size = be32(head, 20) as usize;
            let whole = head[6] == 0
                || (size <= data.len() - data_at
                    && crc_raw(&data[data_at..data_at + size]) == be32(head, 32));
            let block = Block {
                peb,
                sqnum: u64::from(be32(head, 40)) << 32 | u64::from(be32(head, 44)),
                whole,
            };
            let key = (be32(head, 8), be32(head, 12));
            if !numbers.insert((key, block.sqnum)) {
                doubled.insert(key);
            }
            let better = copies
                .get(&key)
                .is_none_or(|have| (block.whole, block.sqnum) > (have.whole, have.sqnum));
            if better {
                copies.insert(key, block);
            }
        }
        let damaged = ecc
            .iter()
            .map(|offset| (*offset / geometry.peb as u64) as usize)
            .collect();
        Ok(Flash {
            geometry,
            source,
            copies,
            doubled,
            damaged,
            nameless: nameless_blocks,
        })
    }

    fn agrees(&self, map: &UbiMap, id: u32, lebs: usize) -> bool {
        (0..lebs as u32).all(|lnum| {
            let judged = self.copies.get(&(id, lnum)).map(|block| block.peb);
            let mapped = map.volumes.get(&id).and_then(|held| held.get(&lnum));
            judged == mapped.map(|leb| leb.peb) && !self.doubled.contains(&(id, lnum))
        })
    }

    fn unclear(&self, plan: &Plan) -> Vec<String> {
        let identity = plan.volumes.iter().find(|v| v.name == IDME_VOLUME);
        let map = choose_blocks(plan, self.source, |id, lnum| {
            (id == TABLE_ID || identity.is_some_and(|volume| id == volume.id))
                && !self.doubled.contains(&(id, lnum))
        });
        let mut unclear = Vec::new();
        if map.is_err() {
            unclear.push(WHOLE.to_owned());
        }
        unclear.extend(self.nameless.iter().map(|name| (*name).to_owned()));
        let volumes = identity.map(|volume| (IDME_VOLUME, volume.id, volume.lebs));
        for (name, id, lebs) in std::iter::once((TABLE, TABLE_ID, TABLE_LEBS)).chain(volumes) {
            let disputed = match &map {
                Ok(map) => !self.agrees(map, id, lebs),
                Err(_) => (0..lebs as u32).any(|lnum| self.doubled.contains(&(id, lnum))),
            };
            if disputed {
                unclear.push(name.to_owned());
            }
        }
        unclear
    }

    fn leb(&self, block: &Block) -> Outcome<Vec<u8>> {
        let raw = self.source.read(
            block.peb as u64 * self.geometry.raw_peb() as u64,
            self.geometry.raw_peb(),
        )?;
        let data = data_of(&self.geometry, &raw);
        Ok(data[self.geometry.peb - self.geometry.leb..].to_vec())
    }

    fn table(&self, lnum: u32) -> Outcome<Option<Vec<u8>>> {
        let Some(block) = self.copies.get(&(TABLE_ID, lnum)) else {
            return Ok(None);
        };
        let mut data = self.leb(block)?;
        if data.len() < RECORDS * RECORD {
            return Ok(None);
        }
        data.truncate(RECORDS * RECORD);
        let sound = data
            .chunks(RECORD)
            .all(|row| crc_raw(&row[..RECORD - 4]) == be32(row, RECORD - 4));
        Ok(sound.then_some(data))
    }

    fn content(&self, plan: &Plan, name: &str) -> Outcome<Option<Vec<u8>>> {
        let Some(volume) = plan.volumes.iter().find(|volume| volume.name == name) else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(volume.lebs * self.geometry.leb);
        for lnum in 0..volume.lebs as u32 {
            match self.copies.get(&(volume.id, lnum)) {
                None => out.extend(bytes::padded(self.geometry.leb)),
                Some(block) if !block.whole || self.damaged.contains(&block.peb) => {
                    return Ok(None);
                }
                Some(block) => out.extend(self.leb(block)?),
            }
        }
        Ok(Some(out))
    }
}

struct TableFaults {
    layout: Vec<String>,
    markers: Vec<String>,
}

fn table_faults(plan: &Plan, table: &[u8]) -> TableFaults {
    let mut faults = TableFaults {
        layout: Vec::new(),
        markers: Vec::new(),
    };
    for (id, row) in table.chunks(RECORD).enumerate() {
        let volume = plan.volumes.iter().find(|volume| volume.id as usize == id);
        let used = be32(row, 0) != 0;
        let Some(volume) = volume else {
            if used {
                faults
                    .layout
                    .push("it has volumes that do not belong there".to_owned());
            }
            continue;
        };
        let length = usize::from(u16::from_be_bytes([row[14], row[15]])).min(127);
        let same = used
            && row[16..16 + length] == *volume.name.as_bytes()
            && be32(row, 0) as usize == volume.lebs
            && be32(row, 4) == 1
            && be32(row, 8) == 0
            && row[12] == 1;
        if !same {
            faults.layout.push(format!(
                "volume {} has another name, size or type",
                volume.name
            ));
        } else if row[13] != 0 {
            faults
                .markers
                .push(format!("volume {} has upd_marker {}", volume.name, row[13]));
        }
    }
    faults
}

fn check(id: impl Into<String>, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        id: id.into(),
        ok,
        detail: detail.into(),
    }
}

fn partitions(plan: &Plan, manifest: &Manifest) -> Check {
    let limits = &plan.limits;
    let same = manifest.mtds.len() == plan.known.partitions.len()
        && manifest
            .mtds
            .iter()
            .zip(&plan.known.partitions)
            .enumerate()
            .all(|(index, (mtd, known))| {
                mtd.index as usize == index
                    && mtd.name == known.name
                    && mtd.size == known.bytes
                    && mtd.erase == limits.peb as u64
                    && mtd.write == limits.page as u64
                    && mtd.oob == limits.oob as u64
            });
    let detail = if same {
        "the eight known ones"
    } else {
        "not the names and sizes of this Echo"
    };
    check("partitions", same, detail)
}

pub(super) fn data_sha(
    plan: &Plan,
    store: &Store,
    manifest: &Manifest,
    mtd: u32,
) -> Outcome<String> {
    let geometry = Geometry::of(plan);
    let mut hash = bytes::hasher();
    for part in manifest.parts.iter().filter(|part| part.mtd == mtd) {
        let raw = store.load(&part_path(part.mtd, part.index), None)?;
        hash.update(data_of(&geometry, &raw));
    }
    Ok(bytes::finish(hash))
}

fn loaders(plan: &Plan, store: &Store, manifest: &Manifest) -> Outcome<[Check; 2]> {
    let mut copies = Vec::new();
    for mtd in BL2_MTDS {
        copies.push(data_sha(plan, store, manifest, mtd)?);
    }
    let different = copies.iter().collect::<BTreeSet<_>>().len();
    let known = copies[0].starts_with(&plan.known.bl2_prefix);
    Ok([
        check(
            "bl2-copies",
            different == 1,
            format!("{different} different contents in four copies"),
        ),
        check(
            "bl2-build",
            known,
            format!(
                "{}, {} build",
                copies[0],
                if known { "the known" } else { "an unknown" }
            ),
        ),
    ])
}

fn volume_table(plan: &Plan, flash: &Flash) -> Outcome<(Check, bool)> {
    let failed = |detail: &str| Ok((check("volume-table", false, detail), false));
    let (Some(first), Some(second)) = (flash.table(0)?, flash.table(1)?) else {
        return failed("a copy is missing or a record has a wrong CRC");
    };
    for table in [&first, &second] {
        let faults = table_faults(plan, table);
        if !faults.layout.is_empty() {
            return failed(&faults.layout.join("; "));
        }
    }
    if first != second {
        return failed("the two copies of the volume table differ");
    }
    let markers = table_faults(plan, &first).markers;
    let detail = if markers.is_empty() {
        format!(
            "{} volumes, two equal copies, no upd_marker",
            plan.volumes.len()
        )
    } else {
        markers.join("; ")
    };
    Ok((check("volume-table", markers.is_empty(), detail), true))
}

fn twins(plan: &Plan, flash: Option<&Flash>) -> Outcome<Vec<Check>> {
    let mut out = Vec::new();
    for (name, first, second) in TWINS {
        let equal_id = format!("{name}-equal");
        let version_id = format!("{name}-version");
        let Some(flash) = flash else {
            out.push(check(equal_id, false, UNCHECKED));
            out.push(check(version_id, false, UNCHECKED));
            continue;
        };
        let held = flash.content(plan, first)?;
        let twin = flash.content(plan, second)?;
        let equal = held.is_some() && held == twin;
        out.push(check(
            equal_id,
            equal,
            format!(
                "{first} and {second}: {}",
                match (&held, &twin) {
                    (Some(_), Some(_)) if equal => "equal",
                    (Some(_), Some(_)) => "different",
                    _ => UNSOUND,
                }
            ),
        ));
        let known = match name {
            "tee" => &plan.known.firmware.tee,
            "scp" => &plan.known.firmware.scp,
            _ => &plan.known.firmware.mcupm,
        };
        out.push(match held.map(|data| sha(&data)) {
            None => check(version_id, false, UNSOUND),
            Some(digest) => {
                let same = digest == *known;
                let word = if same { "the known" } else { "an unknown" };
                check(version_id, same, format!("{digest}, {word} version"))
            }
        });
    }
    Ok(out)
}

fn rollback(plan: &Plan, flash: Option<&Flash>) -> Outcome<Vec<Check>> {
    let mut out = Vec::new();
    for name in STAMPED {
        let id = format!("rollback-{name}");
        let Some(flash) = flash else {
            out.push(check(id, false, UNCHECKED));
            continue;
        };
        let versions = flash
            .content(plan, name)?
            .and_then(|data| anti_rollback(&data).ok())
            .unwrap_or_default();
        let good = !versions.is_empty()
            && versions
                .iter()
                .all(|version| *version == plan.anti_rollback_version);
        let listed: Vec<String> = versions.iter().map(u32::to_string).collect();
        let detail = if listed.is_empty() {
            "anti-rollback-version not readable".to_owned()
        } else {
            format!("anti-rollback-version {}", listed.join(" "))
        };
        out.push(check(id, good, detail));
    }
    Ok(out)
}

fn first_loader(plan: &Plan, flash: Option<&Flash>) -> Outcome<Check> {
    let Some(flash) = flash else {
        return Ok(check("misc", false, UNCHECKED));
    };
    let Some(misc) = flash.content(plan, "misc")? else {
        return Ok(check("misc", false, UNSOUND));
    };
    let good = first_copy(&misc) == First::A;
    let detail = if good {
        "BL2 starts loader a, marked successful"
    } else {
        "BL2 is not set to start loader a, marked successful"
    };
    Ok(check("misc", good, detail))
}

pub const IDME_VOLUME: &str = "idme_nand";
const IDME_MAGIC: &[u8] = b"beefdeed";
const IDME_HEADER: usize = 16;
const IDME_RECORD: usize = 28;
const IDME_ADDRESSES: [&[u8]; 3] = [b"mac_addr", b"wifi_mac_addr", b"wifi_mac"];

fn text_of(data: &[u8]) -> &[u8] {
    data.split(|byte| *byte == 0).next().unwrap_or_default()
}

fn idme_field<'a>(data: &'a [u8], wanted: &[u8]) -> Option<&'a [u8]> {
    if !data.starts_with(IDME_MAGIC) {
        return None;
    }
    let mut at = IDME_HEADER;
    loop {
        let head = data.get(at..at + IDME_RECORD)?;
        let name = text_of(&head[..16]);
        let size = u32::from_le_bytes(head[16..20].try_into().ok()?) as usize;
        let end = (at + IDME_RECORD).checked_add(size)?;
        let value = data.get(at + IDME_RECORD..end)?;
        if name.is_empty() {
            return None;
        }
        if name == wanted {
            return Some(text_of(value));
        }
        at = end;
    }
}

fn usable_address(value: &[u8]) -> bool {
    let digits: Vec<u8> = value
        .iter()
        .filter(|byte| !matches!(byte, b':' | b'\n'))
        .map(u8::to_ascii_lowercase)
        .collect();
    digits.len() == 12
        && digits.iter().all(u8::is_ascii_hexdigit)
        && !digits.iter().all(|digit| *digit == b'0')
        && !digits.iter().all(|digit| *digit == b'f')
        && b"02468ace".contains(&digits[1])
}

fn unit_identity(plan: &Plan, flash: Option<&Flash>) -> Outcome<(Check, Option<String>)> {
    let failed = |detail: &str| Ok((check("identity", false, detail), None));
    let Some(flash) = flash else {
        return failed(UNCHECKED);
    };
    let Some(volume) = plan
        .volumes
        .iter()
        .find(|volume| volume.name == IDME_VOLUME)
    else {
        return failed(UNSOUND);
    };
    if (0..volume.lebs as u32).any(|lnum| !flash.copies.contains_key(&(volume.id, lnum))) {
        return failed("the identity volume is not mapped");
    }
    let Some(data) = flash.content(plan, IDME_VOLUME)? else {
        return failed(UNSOUND);
    };
    let usable = IDME_ADDRESSES
        .iter()
        .any(|name| idme_field(&data, name).is_some_and(usable_address));
    if !usable {
        return failed("the identity volume holds no usable identity");
    }
    Ok((
        check("identity", true, "readable, with a usable factory address"),
        Some(sha(&data)),
    ))
}

pub fn contested(
    plan: &Plan,
    source: &dyn RawSource,
    ecc: &[u64],
    map: &UbiMap,
    saved: &[&str],
) -> Outcome<Vec<String>> {
    let flash = Flash::scan(plan, source, ecc)?;
    let judged = |name: &str| {
        name == "misc"
            || name == IDME_VOLUME
            || STAMPED.contains(&name)
            || TWINS
                .iter()
                .any(|(_, first, second)| name == *first || name == *second)
    };
    let nameless = flash.nameless.iter().map(|name| (*name).to_owned());
    let table = (!flash.agrees(map, TABLE_ID, TABLE_LEBS)).then(|| TABLE.to_owned());
    let volumes = plan
        .volumes
        .iter()
        .filter(|volume| judged(&volume.name) || saved.contains(&volume.name.as_str()))
        .filter(|volume| !flash.agrees(map, volume.id, volume.lebs))
        .map(|volume| volume.name.clone());
    Ok(nameless.chain(table).chain(volumes).collect())
}

pub fn identify(
    plan: &Plan,
    store: &Store,
    progress: &mut dyn FnMut(u64, u64),
) -> Outcome<Identity> {
    let manifest = verify_backup(plan, store, progress)?;
    let mut checks = vec![partitions(plan, &manifest)];
    checks.extend(loaders(plan, store, &manifest)?);
    let source = ubi_source(plan, store, &manifest)?;
    let flash = Flash::scan(plan, &source, &ecc_offsets(plan, &manifest))?;
    let unclear = flash.unclear(plan);
    let (table, usable) = volume_table(plan, &flash)?;
    checks.push(table);
    let flash = usable.then_some(&flash);
    checks.extend(twins(plan, flash)?);
    checks.extend(rollback(plan, flash)?);
    checks.push(first_loader(plan, flash)?);
    let (identity, fingerprint) = unit_identity(plan, flash)?;
    checks.push(identity);
    Ok(Identity {
        checks,
        fingerprint,
        unclear,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EC: usize = 60;
    const VID: usize = VID_AT + 60;

    struct One(Vec<u8>);

    impl RawSource for One {
        fn pebs(&self) -> usize {
            1
        }

        fn read(&self, offset: u64, length: usize) -> Outcome<Vec<u8>> {
            Ok(self.0[offset as usize..offset as usize + length].to_vec())
        }
    }

    fn block(plan: &Plan, volume: bool, filled: bool) -> Vec<u8> {
        let geometry = Geometry::of(plan);
        let mut raw = vec![0xff; geometry.raw_peb()];
        let mut header = |at: usize, magic: &[u8; 5]| {
            raw[at..at + 64].fill(0);
            raw[at..at + 5].copy_from_slice(magic);
            let sum = crc_raw(&raw[at..at + 60]);
            raw[at + 60..at + 64].copy_from_slice(&sum.to_be_bytes());
        };
        header(0, b"UBI#\x01");
        if volume {
            header(VID_AT, b"UBI!\x01");
        }
        if filled {
            let last = geometry.raw_peb() - geometry.oob - 1;
            raw[last] = 0;
        }
        raw
    }

    #[test]
    fn data_that_no_volume_header_names_makes_the_backup_uncertain() {
        let plan = Plan::shipped();
        let page = plan.limits.page as u64;
        let last = plan.limits.peb as u64 - page;
        let wiped = |mut raw: Vec<u8>| {
            raw[..plan.limits.page].fill(0xff);
            raw
        };
        let broken = |mut raw: Vec<u8>, places: &[usize]| {
            for at in places {
                raw[*at] ^= 1;
            }
            raw
        };
        let used = || block(&plan, true, true);
        let begun = || block(&plan, true, false);
        let free = || block(&plan, false, false);
        type Case<'a> = (&'a str, Vec<u8>, &'a [u64], Option<&'a str>);
        let cases: [Case; 17] = [
            ("whole", used(), &[], None),
            ("volume header", broken(used(), &[VID]), &[], Some(UNNAMED)),
            ("begun", broken(begun(), &[VID]), &[], None),
            ("begun, unread header", broken(begun(), &[VID]), &[0], None),
            (
                "begun, unread data",
                broken(begun(), &[VID]),
                &[last],
                Some(UNREAD),
            ),
            ("unread data", broken(used(), &[VID]), &[page], Some(UNREAD)),
            ("erase header", broken(used(), &[EC]), &[], None),
            ("both", broken(used(), &[EC, VID]), &[], None),
            (
                "both, unread",
                broken(used(), &[EC, VID]),
                &[0],
                Some(UNREAD),
            ),
            ("no volume header", block(&plan, false, true), &[], None),
            (
                "no header, unread",
                block(&plan, false, true),
                &[0],
                Some(UNNAMED),
            ),
            ("free", free(), &[], None),
            ("free, unread", free(), &[0], None),
            ("read as blank", wiped(used()), &[0], Some(UNREAD)),
            ("another block", used(), &[last + page], None),
            ("unread header", broken(used(), &[VID]), &[0], Some(UNNAMED)),
            (
                "unread block",
                broken(used(), &[VID]),
                &[0, last],
                Some(UNREAD),
            ),
        ];
        for (name, raw, ecc, found) in cases {
            let source = One(raw);
            let flash = Flash::scan(&plan, &source, ecc).unwrap();
            assert_eq!(flash.nameless, found.into_iter().collect(), "{name}");
        }
    }
}
