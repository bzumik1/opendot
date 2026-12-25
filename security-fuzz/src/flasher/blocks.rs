use crate::source::Source;
use opendot_flasher::api::{Outcome, Stop};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::fdt::{fdt_size, is_fit};
use opendot_flasher::core::plan::{Plan, Volume};
use opendot_flasher::core::ubi::{
    IdmeCheck, RawSource, compare_idme, image_length, peb_of, read_volume, scan_ubi,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

const PAGE: usize = 256;
const OOB: usize = 8;
const PAGES: usize = 96;
const PEB: usize = PAGE * PAGES;
const LEB: usize = PEB - PAGE;
const RAW: usize = PAGES * (PAGE + OOB);
const LAYOUT: u32 = 0x7fff_efff;
const RECORD: usize = 172;
const IDME: u32 = 4;
const SPARE: u8 = 0x5a;

static SMALL: LazyLock<Plan> = LazyLock::new(|| {
    let mut plan = super::plan().clone();
    plan.limits.page = PAGE;
    plan.limits.oob = OOB;
    plan.limits.peb = PEB;
    plan.limits.leb = LEB;
    let volume = |name: &str, id, lebs| Volume {
        name: name.to_owned(),
        id,
        lebs,
    };
    plan.volumes = vec![
        volume("uboot_a", 0, 2),
        volume("idme_nand", IDME, 1),
        volume("boot_a", 7, 3),
        volume("system_a", 9, 2),
    ];
    plan
});

static SUMS: LazyLock<[u32; 256]> = LazyLock::new(|| {
    let mut table = [0u32; 256];
    for (index, entry) in table.iter_mut().enumerate() {
        let mut value = index as u32;
        for _ in 0..8 {
            value = if value & 1 == 1 {
                0xedb8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
        }
        *entry = value;
    }
    table
});

static TABLE: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut table = vec![0u8; 128 * RECORD];
    for volume in &SMALL.volumes {
        let record = &mut table[volume.id as usize * RECORD..][..RECORD];
        put(record, 0, volume.lebs as u32);
        put(record, 4, 1);
        record[12] = 1;
        record[15] = volume.name.len() as u8;
        record[16..16 + volume.name.len()].copy_from_slice(volume.name.as_bytes());
    }
    for record in table.chunks_mut(RECORD) {
        seal(record);
    }
    table
});

fn sum(data: &[u8]) -> u32 {
    data.iter().fold(u32::MAX, |sum, byte| {
        SUMS[((sum ^ u32::from(*byte)) & 0xff) as usize] ^ (sum >> 8)
    })
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

fn put(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

fn seal(record: &mut [u8]) {
    let end = record.len() - 4;
    let value = sum(&record[..end]);
    put(record, end, value);
}

#[derive(Clone, Copy)]
enum Vid {
    Blank,
    Bad,
    Good {
        volume: u32,
        lnum: u32,
        sqnum: u64,
        compat: u8,
        whole: bool,
    },
}

#[derive(Clone, Copy)]
enum Kind {
    Erased,
    Ignored,
    Ec {
        at: usize,
        data: usize,
        seq: u32,
        vid: Vid,
    },
}

struct Scan {
    seq: u32,
    volumes: BTreeMap<u32, BTreeMap<u32, (usize, u64)>>,
    ignored: usize,
}

struct Maker<'a, 'b> {
    source: &'a mut Source<'b>,
    seq: u32,
    at: usize,
    next: u64,
    vague: bool,
}

impl Maker<'_, '_> {
    fn head(&mut self, bytes: &mut [u8], at: usize, data: usize, seq: u32) {
        bytes[..64].fill(0);
        bytes[..5].copy_from_slice(b"UBI#\x01");
        put(bytes, 16, at as u32);
        put(bytes, 20, data as u32);
        put(bytes, 24, seq);
        seal(&mut bytes[..64]);
    }

    fn table(&mut self, bytes: &mut [u8]) {
        let table = &mut bytes[PAGE..PAGE + 128 * RECORD];
        table.copy_from_slice(&TABLE);
        let choice = self.source.byte();
        if choice < 176 {
            return;
        }
        let id = self.source.pick(&[0usize, 4, 7, 9, 20, 127]);
        let record = &mut table[id * RECORD..][..RECORD];
        match choice % 10 {
            0 => put(record, 0, word(record, 0) + 1),
            1 => put(record, 4, 2),
            2 => put(record, 8, 1),
            3 => record[12] = 2,
            4 => record[13] = 1,
            5 => record[15] = record[15].wrapping_add(1),
            6 => record[16] ^= 0x20,
            7 => record[..168].fill(0),
            8 => record[14] = 0x80,
            _ => {}
        }
        seal(record);
        if choice % 10 == 9 {
            record[RECORD - 1] ^= 1;
        }
    }

    fn block(&mut self, index: usize) -> (Kind, Vec<u8>) {
        let mut bytes = vec![0xff; PEB];
        let choice = self.source.byte();
        let table = index < 2 && choice < 200;
        let kind = if table { 0 } else { choice % 16 };
        match kind {
            1 => return (Kind::Erased, bytes),
            2 => {
                bytes[self.source.below(PAGE)] = 0;
                bytes[0] = 0;
                return (Kind::Ignored, bytes);
            }
            3 => {
                self.head(&mut bytes, self.at, PAGE, self.seq);
                match self.source.byte() % 3 {
                    0 => bytes[3] ^= 1,
                    1 => bytes[4] = 2,
                    _ => bytes[60] ^= 1,
                }
                return (Kind::Ignored, bytes);
            }
            _ => {}
        }
        let (mut at, mut data, mut seq) = (self.at, PAGE, self.seq);
        match kind {
            4 => data = self.source.pick(&[0, 64, PAGE - 1, PAGE + 1, PEB]),
            5 => {
                at = self
                    .source
                    .pick(&[0, 63, PAGE - 63, PAGE, 0x7fff_ffff, 0xffff_ffff])
            }
            6 => seq ^= 1 << self.source.below(32),
            7 => {
                at = self.source.pick(&[64, 128, 192]);
                self.vague |= at != self.at;
            }
            _ => {}
        }
        self.head(&mut bytes, at, data, seq);
        let sound = data == PAGE && at >= 64 && at + 64 <= PAGE;
        let mut vid = Vid::Blank;
        if sound && kind != 8 {
            vid = self.vid(&mut bytes, at, table.then_some(index as u32), kind);
        }
        (Kind::Ec { at, data, seq, vid }, bytes)
    }

    fn vid(&mut self, bytes: &mut [u8], at: usize, table: Option<u32>, kind: u8) -> Vid {
        let mut volume = self.source.pick(&[0, IDME, 7, 9, 0, 7, LAYOUT, 9]);
        let mut lnum = self.source.below(4) as u32;
        if let Some(index) = table {
            (volume, lnum) = (LAYOUT, index);
            self.table(bytes);
        } else {
            let filled = self.source.pick(&[100, 0, 1, LEB]);
            let fill = self.source.byte();
            bytes[PAGE..PAGE + filled].fill(fill);
        }
        let mut compat = 0;
        if kind == 9 {
            volume = self
                .source
                .pick(&[12, 100, LAYOUT - 1, LAYOUT + 1, u32::MAX]);
            compat = self.source.pick(&[0, 5, 1, 4]);
        }
        let choice = self.source.byte();
        let sqnum = if choice < 208 {
            self.next += 1;
            self.next + 8
        } else {
            u64::from(choice % 4)
        };
        let copy = u8::from(kind == 10 || kind == 11);
        let size = match kind {
            11 => self.source.pick(&[LEB + 1, 0x7fff_ffff, 0xffff_ffff]),
            _ => self.source.pick(&[LEB, 100, 0, 1]),
        };
        let honest = self.source.byte() < 192;
        let wanted = if size <= LEB {
            sum(&bytes[PAGE..PAGE + size])
        } else {
            0
        };
        let check = if honest { wanted } else { wanted ^ 1 };
        let head = &mut bytes[at..at + 64];
        head.fill(0);
        head[..5].copy_from_slice(b"UBI!\x01");
        head[5] = 1;
        head[6] = copy;
        head[7] = compat;
        put(head, 8, volume);
        put(head, 12, lnum);
        put(head, 20, size as u32);
        put(head, 32, check);
        head[40..48].copy_from_slice(&sqnum.to_be_bytes());
        seal(head);
        if kind == 12 {
            match self.source.byte() % 3 {
                0 => head[3] ^= 1,
                1 => head[4] = 2,
                _ => head[63] ^= 1,
            }
            return Vid::Bad;
        }
        Vid::Good {
            volume,
            lnum,
            sqnum,
            compat,
            whole: copy == 0 || (size <= LEB && honest),
        }
    }
}

struct Dump<'a> {
    blocks: &'a [Vec<u8>],
    fail: Cell<usize>,
    failed: Cell<bool>,
}

impl RawSource for Dump<'_> {
    fn pebs(&self) -> usize {
        self.blocks.len()
    }

    fn read(&self, offset: u64, length: usize) -> Outcome<Vec<u8>> {
        if self.fail.get() == 1 {
            self.failed.set(true);
            return Err(Stop::new("E_TEST", "The dump cannot be read."));
        }
        self.fail.set(self.fail.get().saturating_sub(1));
        let end = offset as usize + length;
        assert!(length <= RAW && end <= self.blocks.len() * RAW);
        let byte = |spot: usize| {
            let (page, within) = (spot % RAW / (PAGE + OOB), spot % RAW % (PAGE + OOB));
            if within < PAGE {
                self.blocks[spot / RAW][page * PAGE + within]
            } else {
                SPARE
            }
        };
        Ok((offset as usize..end).map(byte).collect())
    }
}

fn scan(kinds: &[Kind], damaged: &BTreeSet<usize>) -> Option<Scan> {
    let known = |volume: u32| SMALL.volumes.iter().any(|entry| entry.id == volume);
    let mut volumes: BTreeMap<u32, BTreeMap<u32, (usize, u64)>> = BTreeMap::new();
    let mut image = None;
    let mut ignored = 0;
    for (peb, kind) in kinds.iter().enumerate() {
        let (at, data, seq, vid) = match *kind {
            Kind::Erased => continue,
            Kind::Ignored => {
                ignored += 1;
                continue;
            }
            Kind::Ec { at, data, seq, vid } => (at, data, seq, vid),
        };
        if data != PAGE || at < 64 || at + 64 > PAGE || image.is_some_and(|image| image != seq) {
            return None;
        }
        image = Some(seq);
        let (volume, lnum, sqnum, compat, whole) = match vid {
            Vid::Blank => continue,
            Vid::Bad => {
                ignored += 1;
                continue;
            }
            Vid::Good {
                volume,
                lnum,
                sqnum,
                compat,
                whole,
            } => (volume, lnum, sqnum, compat, whole),
        };
        if volume != LAYOUT && !known(volume) {
            if compat == 5 {
                return None;
            }
            ignored += 1;
            continue;
        }
        let lebs = volumes.entry(volume).or_default();
        if let Some(&(other, old)) = lebs.get(&lnum) {
            if old == sqnum {
                return None;
            }
            let newer = sqnum > old;
            let kept = match kinds[other] {
                Kind::Ec {
                    vid: Vid::Good { whole, .. },
                    ..
                } => whole,
                _ => unreachable!(),
            };
            if newer != if newer { whole } else { kept } {
                continue;
            }
        }
        lebs.insert(lnum, (peb, sqnum));
    }
    let mapped = |peb: &usize| {
        volumes
            .values()
            .any(|lebs| lebs.values().any(|leb| leb.0 == *peb))
    };
    if damaged.iter().any(mapped) {
        return None;
    }
    Some(Scan {
        seq: image?,
        volumes,
        ignored,
    })
}

fn listed(blocks: &[Vec<u8>], scan: &Scan) -> bool {
    let mut tables = Vec::new();
    for lnum in [0, 1] {
        let Some((peb, _)) = scan.volumes.get(&LAYOUT).and_then(|lebs| lebs.get(&lnum)) else {
            continue;
        };
        let table = &blocks[*peb][PAGE..PAGE + 128 * RECORD];
        let sealed = |record: &[u8]| sum(&record[..RECORD - 4]) == word(record, RECORD - 4);
        if table.chunks(RECORD).all(sealed) {
            tables.push(table);
        }
    }
    if tables.len() == 2 && tables[0] != tables[1] {
        return false;
    }
    let Some(table) = tables.first() else {
        return false;
    };
    let mut count = 0;
    for (id, record) in table.chunks(RECORD).enumerate() {
        if word(record, 0) == 0 {
            continue;
        }
        count += 1;
        let Some(entry) = SMALL.volumes.iter().find(|entry| entry.id as usize == id) else {
            return false;
        };
        let length = usize::from(u16::from_be_bytes([record[14], record[15]])).min(127);
        let same = record[16..16 + length] == *entry.name.as_bytes()
            && word(record, 0) as usize == entry.lebs
            && word(record, 4) == 1
            && word(record, 8) == 0
            && record[12..14] == [1, 0];
        if !same {
            return false;
        }
    }
    count == SMALL.volumes.len()
        && SMALL.volumes.iter().all(|entry| {
            scan.volumes
                .get(&entry.id)
                .is_none_or(|lebs| lebs.keys().all(|lnum| (*lnum as usize) < entry.lebs))
        })
}

fn moved(before: &[u8], after: &[u8]) -> IdmeCheck {
    let sound =
        |head: &[u8], magic: &[u8]| head[..4] == *magic && sum(&head[..60]) == word(head, 60);
    let at = word(after, 16) as usize;
    if !sound(&after[..64], b"UBI#") {
        IdmeCheck::Moved
    } else if word(after, 24) != word(before, 24) || at < 64 || at + 64 > PAGE {
        IdmeCheck::Different
    } else if !sound(&after[at..at + 64], b"UBI!") || word(after, at + 8) != IDME {
        IdmeCheck::Moved
    } else if after[PAGE..] == before[PAGE..] {
        IdmeCheck::Same
    } else {
        IdmeCheck::Different
    }
}

fn length(source: &mut Source) {
    let plan = &*SMALL;
    let name = source.pick(&[
        "uboot_a",
        "system_a",
        "boot_a",
        "idme_nand",
        "cache",
        "boot_b",
    ]);
    let mut head = vec![0u8; source.pick(&[96, 95, 40, 39, 0, 200])];
    let size = source.number();
    let kind = source.byte() % 4;
    if kind == 0 && head.len() >= 48 {
        head[..4].copy_from_slice(b"hsqs");
        head[40..48].copy_from_slice(&size.to_le_bytes());
    } else if kind == 1 && head.len() >= 8 {
        head[..4].copy_from_slice(&[0xd0, 0x0d, 0xfe, 0xed]);
        put(&mut head, 4, size as u32);
    }
    let used = source.number().min(1 << 40) as usize;
    let whole = plan
        .volumes
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.lebs * LEB);
    let squash = (head.len() >= 96 && head[..4] == *b"hsqs" && (96..=1 << 30).contains(&size))
        .then(|| (size as usize).div_ceil(4096) * 4096);
    let want = match (name, whole) {
        (_, None) => None,
        ("uboot_a", whole) => whole,
        ("system_a", Some(whole)) => squash.filter(|length| *length <= whole && used <= *length),
        (_, Some(whole)) => fdt_size(&head)
            .ok()
            .filter(|_| is_fit(&head))
            .map(|fit| whole.min((used.div_ceil(PAGE) * PAGE).max(fit))),
    };
    let found = image_length(plan, name, &head, used).ok();
    assert_eq!(found, want);
    assert!(found.is_none_or(|found| Some(found) <= whole));
}

fn idme(source: &mut Source, blocks: &[Vec<u8>]) {
    let whole = Dump {
        blocks,
        fail: Cell::new(0),
        failed: Cell::new(false),
    };
    let raw = |index: usize| whole.read((index * RAW) as u64, RAW).expect("a whole dump");
    let before = source.below(blocks.len());
    let after = source.below(blocks.len());
    let (mut dump, mut now) = (raw(before), raw(after));
    let cut = source.byte();
    if cut >= 240 {
        dump.truncate(RAW - 1 - usize::from(cut % 2) * RAW / 2);
    } else if cut >= 224 {
        now.truncate(RAW - 1 - usize::from(cut % 2) * RAW / 2);
    }
    let found = compare_idme(&SMALL, &dump, &now);
    if cut >= 224 {
        assert!(found.is_err());
    } else {
        assert_eq!(found.ok(), Some(moved(&blocks[before], &blocks[after])));
    }
}

pub fn ubi(data: &[u8]) {
    let mut source = Source::new(data);
    let plan = &*SMALL;
    let count = 3 + source.below(8);
    let seq = source.u32();
    let at = source.pick(&[64, 128, 192]);
    let mut maker = Maker {
        source: &mut source,
        seq,
        at,
        next: 0,
        vague: false,
    };
    let (kinds, mut blocks): (Vec<Kind>, Vec<Vec<u8>>) =
        (0..count).map(|index| maker.block(index)).unzip();
    let mut vague = maker.vague;
    let choice = source.byte();
    if choice >= 232 {
        let (block, spot) = (source.below(count), source.below(2 * PAGE));
        blocks[block][spot] ^= 1 << (choice % 8);
        vague = true;
    }
    let fail = match source.byte() {
        choice @ 240.. => 1 + usize::from(choice % 8),
        _ => 0,
    };
    let offsets: Vec<u64> = (0..source.below(3))
        .map(|_| (source.below(count + 1) * PEB + source.below(PEB)) as u64)
        .collect();
    let damaged = offsets
        .iter()
        .map(|offset| *offset as usize / PEB)
        .collect();
    let dump = Dump {
        blocks: &blocks,
        fail: Cell::new(fail),
        failed: Cell::new(false),
    };
    let found = scan_ubi(plan, &dump, &offsets);
    if dump.failed.get() {
        assert!(found.is_err_and(|stop| stop.code == "E_TEST"));
        return;
    }
    let want = scan(&kinds, &damaged).filter(|scan| listed(&blocks, scan));
    match (&found, &want) {
        _ if vague => {}
        (Ok(map), Some(scan)) => {
            let volumes: BTreeMap<u32, BTreeMap<u32, (usize, u64)>> = map
                .volumes
                .iter()
                .map(|(id, lebs)| {
                    let lebs = lebs.iter().map(|(lnum, leb)| (*lnum, (leb.peb, leb.sqnum)));
                    (*id, lebs.collect())
                })
                .collect();
            assert_eq!(
                (map.image_seq, map.ignored, &volumes),
                (scan.seq, scan.ignored, &scan.volumes)
            );
        }
        (Err(stop), None) => assert_eq!(stop.code, "E_UNEXPECTED"),
        _ => panic!("the scan and its model disagree"),
    }
    idme(&mut source, &blocks);
    length(&mut source);
    let Ok(map) = found else {
        return;
    };
    for (id, lebs) in &map.volumes {
        let entry = plan.volumes.iter().find(|entry| entry.id == *id);
        assert!(entry.is_some() || *id == LAYOUT);
        for (lnum, leb) in lebs {
            assert!(leb.peb < count && !damaged.contains(&leb.peb));
            assert!(entry.is_none_or(|entry| (*lnum as usize) < entry.lebs));
        }
    }
    let entry = &plan.volumes[source.below(plan.volumes.len())];
    let mut whole = Vec::new();
    for lnum in 0..entry.lebs as u32 {
        let peb = peb_of(plan, &map, &entry.name, lnum);
        assert_eq!(
            peb,
            map.volumes
                .get(&entry.id)
                .and_then(|lebs| lebs.get(&lnum))
                .map(|leb| leb.peb)
        );
        match peb {
            Some(peb) => whole.extend_from_slice(&blocks[peb][PAGE..]),
            None => whole.resize(whole.len() + LEB, 0xff),
        }
    }
    let mut seen = Vec::new();
    let read = read_volume(plan, &dump, &map, &entry.name, &mut |data| {
        assert_eq!(data.len(), LEB);
        seen.extend_from_slice(data);
        Ok(())
    });
    let Ok(read) = read else {
        assert!(dump.failed.get());
        return;
    };
    let used = whole
        .iter()
        .rposition(|byte| *byte != 0xff)
        .map_or(0, |last| last + 1);
    assert_eq!((read.sha256, read.used), (sha(&whole), used));
    assert_eq!(seen, whole);
}
