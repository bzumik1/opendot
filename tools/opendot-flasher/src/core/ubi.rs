use crate::api::Outcome;
use crate::core::bytes::{self, be32, crc_raw, hasher, hex, padded};
use crate::core::fdt::{fdt_size, is_fit};
use crate::core::plan::Plan;
use crate::core::record::squashfs_length;
use crate::core::stop::plain;
use sha2::Digest as _;
use std::collections::{BTreeMap, BTreeSet};

const LAYOUT: u32 = 0x7fff_efff;
const RECORD: usize = 172;

pub trait RawSource {
    fn pebs(&self) -> usize;
    fn read(&self, offset: u64, length: usize) -> Outcome<Vec<u8>>;
}

#[derive(Clone, Copy, Debug)]
pub struct Leb {
    pub peb: usize,
    pub sqnum: u64,
}

#[derive(Debug)]
pub struct UbiMap {
    pub image_seq: u32,
    pub volumes: BTreeMap<u32, BTreeMap<u32, Leb>>,
    pub ignored: usize,
}

pub struct Geometry {
    pub peb: usize,
    pub leb: usize,
    pub page: usize,
    pub oob: usize,
}

impl Geometry {
    pub fn of(plan: &Plan) -> Geometry {
        Geometry {
            peb: plan.limits.peb,
            leb: plan.limits.leb,
            page: plan.limits.page,
            oob: plan.limits.oob,
        }
    }

    pub fn raw_page(&self) -> usize {
        self.page + self.oob
    }

    pub fn raw_peb(&self) -> usize {
        self.peb / self.page * self.raw_page()
    }

    fn strip(&self, raw: &[u8]) -> Outcome<Vec<u8>> {
        if raw.len() < self.raw_peb() {
            return Err(plain("a raw block is cut off"));
        }
        let mut out = Vec::with_capacity(self.peb);
        for page in 0..self.peb / self.page {
            let at = page * self.raw_page();
            out.extend_from_slice(&raw[at..at + self.page]);
        }
        Ok(out)
    }

    fn read_leb(&self, source: &dyn RawSource, peb: usize) -> Outcome<Vec<u8>> {
        let raw = source.read(peb as u64 * self.raw_peb() as u64, self.raw_peb())?;
        let mut data = self.strip(&raw)?;
        Ok(data.split_off(self.peb - self.leb))
    }
}

fn header_ok(data: &[u8]) -> bool {
    crc_raw(&data[..60]) == be32(data, 60)
}

fn be64(data: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(data[at..at + 8].try_into().unwrap())
}

pub fn scan_ubi(plan: &Plan, source: &dyn RawSource, ecc_offsets: &[u64]) -> Outcome<UbiMap> {
    let map = choose_ubi(plan, source)?;
    check_ubi(plan, source, &map, ecc_offsets)?;
    Ok(map)
}

pub fn choose_ubi(plan: &Plan, source: &dyn RawSource) -> Outcome<UbiMap> {
    choose_blocks(plan, source, |_, _| true)
}

pub(super) fn choose_blocks(
    plan: &Plan,
    source: &dyn RawSource,
    include: impl Fn(u32, u32) -> bool,
) -> Outcome<UbiMap> {
    let geo = Geometry::of(plan);
    let mut volumes: BTreeMap<u32, BTreeMap<u32, Leb>> = BTreeMap::new();
    let mut image_seq: Option<u32> = None;
    let mut ignored = 0usize;
    let data_at = geo.peb - geo.leb;
    for peb in 0..source.pebs() {
        let page = source.read(peb as u64 * geo.raw_peb() as u64, geo.page)?;
        if page.iter().all(|byte| *byte == 0xff) {
            continue;
        }
        let ec = &page[..64];
        if ec[..5] != [0x55, 0x42, 0x49, 0x23, 0x01] || !header_ok(ec) {
            ignored += 1;
            continue;
        }
        let vid_offset = be32(ec, 16) as usize;
        if be32(ec, 20) as usize != data_at || vid_offset < 64 || vid_offset + 64 > data_at {
            return Err(plain("this UBI has another layout"));
        }
        let seq = be32(ec, 24);
        if image_seq.is_some_and(|known| known != seq) {
            return Err(plain("the dump holds two different UBI images"));
        }
        image_seq = Some(seq);
        let vid = &page[vid_offset..vid_offset + 64];
        if vid.iter().all(|byte| *byte == 0xff) {
            continue;
        }
        if vid[..5] != [0x55, 0x42, 0x49, 0x21, 0x01] || !header_ok(vid) {
            ignored += 1;
            continue;
        }
        let volume = be32(vid, 8);
        let lnum = be32(vid, 12);
        if !include(volume, lnum) {
            continue;
        }
        let sqnum = be64(vid, 40);
        if volume != LAYOUT && !plan.volumes.iter().any(|entry| entry.id == volume) {
            if vid[7] == 5 {
                return Err(plain("the dump holds an unknown internal volume"));
            }
            ignored += 1;
            continue;
        }
        let lebs = volumes.entry(volume).or_default();
        if let Some(other) = lebs.get(&lnum).copied() {
            if other.sqnum == sqnum {
                return Err(plain("two blocks have the same sequence number"));
            }
            let candidate = if other.sqnum > sqnum { other.peb } else { peb };
            let raw =
                geo.strip(&source.read(candidate as u64 * geo.raw_peb() as u64, geo.raw_peb())?)?;
            let header = &raw[vid_offset..vid_offset + 64];
            let size = be32(header, 20) as usize;
            let whole = header[6] == 0
                || (size <= geo.leb && crc_raw(&raw[data_at..data_at + size]) == be32(header, 32));
            if (candidate == peb) != whole {
                continue;
            }
        }
        lebs.insert(lnum, Leb { peb, sqnum });
    }
    let Some(image_seq) = image_seq else {
        return Err(plain("the dump holds no UBI image"));
    };
    Ok(UbiMap {
        image_seq,
        volumes,
        ignored,
    })
}

pub fn check_ubi(
    plan: &Plan,
    source: &dyn RawSource,
    map: &UbiMap,
    ecc_offsets: &[u64],
) -> Outcome<()> {
    let geo = Geometry::of(plan);
    let damaged: BTreeSet<usize> = ecc_offsets
        .iter()
        .map(|offset| (*offset / geo.peb as u64) as usize)
        .collect();
    for (id, lebs) in &map.volumes {
        for (lnum, leb) in lebs {
            if damaged.contains(&leb.peb) {
                return Err(plain(format!(
                    "block {lnum} of volume {id} could not be read without errors"
                )));
            }
        }
    }
    check_volume_table(plan, source, map)
}

fn check_volume_table(plan: &Plan, source: &dyn RawSource, map: &UbiMap) -> Outcome<()> {
    let geo = Geometry::of(plan);
    let layout = map.volumes.get(&LAYOUT);
    let mut tables: Vec<Vec<u8>> = Vec::new();
    for lnum in [0u32, 1] {
        let Some(leb) = layout.and_then(|lebs| lebs.get(&lnum)) else {
            continue;
        };
        let table = geo.read_leb(source, leb.peb)?[..128 * RECORD].to_vec();
        let good = (0..128).all(|i| {
            let record = &table[i * RECORD..(i + 1) * RECORD];
            crc_raw(&record[..RECORD - 4]) == be32(record, RECORD - 4)
        });
        if good {
            tables.push(table);
        }
    }
    if tables.len() == 2 && tables[0] != tables[1] {
        return Err(plain("the two volume tables differ"));
    }
    let Some(table) = tables.first() else {
        return Err(plain("the dump holds no valid volume table"));
    };
    let mut count = 0;
    for id in 0..128usize {
        let record = &table[id * RECORD..(id + 1) * RECORD];
        if be32(record, 0) == 0 {
            continue;
        }
        count += 1;
        let entry = plan.volumes.iter().find(|volume| volume.id as usize == id);
        let length = u16::from_be_bytes([record[14], record[15]]) as usize;
        let name: String = record[16..16 + length.min(127)]
            .iter()
            .map(|b| *b as char)
            .collect();
        let known = entry.is_some_and(|entry| {
            name == entry.name
                && be32(record, 0) as usize == entry.lebs
                && be32(record, 4) == 1
                && be32(record, 8) == 0
                && record[12] == 1
        });
        let Some(entry) = entry.filter(|_| known) else {
            return Err(plain(format!("volume {id} is not the one this kit knows")));
        };
        if record[13] != 0 {
            return Err(plain(format!(
                "an update of {} was interrupted",
                entry.name
            )));
        }
    }
    if count != plan.volumes.len() {
        return Err(plain("this UBI has another number of volumes"));
    }
    for (id, lebs) in &map.volumes {
        if let Some(entry) = plan.volumes.iter().find(|volume| volume.id == *id)
            && lebs.keys().any(|lnum| *lnum as usize >= entry.lebs)
        {
            return Err(plain(format!("{} is too long", entry.name)));
        }
    }
    Ok(())
}

pub struct VolumeHash {
    pub sha256: String,
    pub used: usize,
}

pub fn read_volume(
    plan: &Plan,
    source: &dyn RawSource,
    map: &UbiMap,
    name: &str,
    sink: &mut dyn FnMut(&[u8]) -> Outcome<()>,
) -> Outcome<VolumeHash> {
    let geo = Geometry::of(plan);
    let entry = plan
        .volumes
        .iter()
        .find(|volume| volume.name == name)
        .ok_or_else(|| plain(format!("no volume {name}")))?;
    let lebs = map.volumes.get(&entry.id);
    let mut hash = hasher();
    let blank = padded(geo.leb);
    let mut used = 0usize;
    for lnum in 0..entry.lebs {
        let leb = lebs.and_then(|lebs| lebs.get(&(lnum as u32)));
        let data = match leb {
            Some(leb) => geo.read_leb(source, leb.peb)?,
            None => blank.clone(),
        };
        hash.update(&data);
        if leb.is_some() {
            let mut last = data.len();
            while last > 0 && data[last - 1] == 0xff {
                last -= 1;
            }
            if last > 0 {
                used = lnum * geo.leb + last;
            }
        }
        sink(&data)?;
    }
    Ok(VolumeHash {
        sha256: bytes::hex(&hash.finalize()),
        used,
    })
}

pub fn peb_of(plan: &Plan, map: &UbiMap, name: &str, lnum: u32) -> Option<usize> {
    let id = plan.volumes.iter().find(|volume| volume.name == name)?.id;
    map.volumes.get(&id)?.get(&lnum).map(|leb| leb.peb)
}

pub fn image_length(plan: &Plan, name: &str, head: &[u8], used: usize) -> Outcome<usize> {
    let total = plan
        .volumes
        .iter()
        .find(|volume| volume.name == name)
        .ok_or_else(|| plain(format!("no volume {name}")))?;
    let size = total.lebs * plan.limits.leb;
    if name.starts_with("uboot_") || name == "cache" {
        return Ok(size);
    }
    if name.starts_with("system_") {
        let length = squashfs_length(head)?;
        if length > size || used > length {
            return Err(plain(format!("{name} holds more than its SquashFS image")));
        }
        return Ok(length);
    }
    if !is_fit(head) {
        return Err(plain(format!("{name} holds no FIT")));
    }
    Ok(size.min((used.div_ceil(plan.limits.page) * plan.limits.page).max(fdt_size(head)?)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdmeCheck {
    Same,
    Moved,
    Different,
}

pub fn compare_idme(plan: &Plan, dump: &[u8], now: &[u8]) -> Outcome<IdmeCheck> {
    let geo = Geometry::of(plan);
    let before = geo.strip(dump)?;
    let after = geo.strip(now)?;
    let data_at = geo.peb - geo.leb;
    let magic = after[..4] == [0x55, 0x42, 0x49, 0x23] && header_ok(&after[..64]);
    if !magic {
        return Ok(IdmeCheck::Moved);
    }
    if be32(&after, 24) != be32(&before, 24) {
        return Ok(IdmeCheck::Different);
    }
    let at = be32(&after, 16) as usize;
    if at < 64 || at + 64 > data_at {
        return Ok(IdmeCheck::Different);
    }
    let vid = &after[at..at + 64];
    let same = vid[..4] == [0x55, 0x42, 0x49, 0x21] && header_ok(vid);
    let id = plan
        .volumes
        .iter()
        .find(|volume| volume.name == "idme_nand")
        .map(|volume| volume.id);
    if !same || Some(be32(vid, 8)) != id {
        return Ok(IdmeCheck::Moved);
    }
    Ok(if hex(&after[data_at..]) == hex(&before[data_at..]) {
        IdmeCheck::Same
    } else {
        IdmeCheck::Different
    })
}
