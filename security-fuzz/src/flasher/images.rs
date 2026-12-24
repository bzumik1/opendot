use crate::source::Source;
use opendot_flasher::core::{
    bytes::{crc32, hex, sha, unhex},
    fdt::{anti_rollback, fdt_size, is_fit, properties},
    plan::{Slot, StepKind},
    record::{
        Builds, SlotRecord, build_id, decode_record, encode_record, plan_record, read_record,
        record_image, squashfs_length,
    },
    uboot::{inspect_pair, inspect_single, inspect_uboot},
};

use super::plan;

const VERSION: &str = "anti-rollback-version";
const NAMES: [&str; 5] = [
    "data",
    "hash",
    "anti-rollback-versio",
    "anti-rollback-version2",
    "",
];
const NODES: [&[u8]; 5] = [b"", b"images", b"kernel-1", b"\x80\xff", b"conf@1"];

#[derive(Debug, PartialEq)]
struct Seen {
    path: String,
    name: String,
    at: usize,
    length: usize,
}

fn word(data: &[u8], at: u64) -> Option<u32> {
    let at = usize::try_from(at).ok()?;
    let raw = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(raw.try_into().unwrap()))
}

fn name(body: &[u8], at: u64) -> Option<String> {
    let rest = body.get(usize::try_from(at).ok()?..)?;
    let length = rest.iter().take(256).position(|byte| *byte == 0)?;
    Some(
        rest[..length]
            .iter()
            .map(|byte| char::from(*byte))
            .collect(),
    )
}

fn walk(data: &[u8]) -> Option<Vec<Seen>> {
    if data.len() < 40 || data[..4] != [0xd0, 0x0d, 0xfe, 0xed] {
        return None;
    }
    let size = word(data, 4)? as usize;
    if size < 40 || size > data.len() {
        return None;
    }
    let body = &data[..size];
    let mut at = u64::from(word(body, 8)?);
    let strings = u64::from(word(body, 12)?);
    let mut open: Vec<String> = Vec::new();
    let mut seen = Vec::new();
    loop {
        let token = word(body, at)?;
        at += 4;
        match token {
            1 => {
                let node = name(body, at)?;
                at += (node.chars().count() as u64 + 4) & !3;
                open.push(node);
                if open.len() > 32 {
                    return None;
                }
            }
            2 => {
                open.pop()?;
            }
            3 => {
                let length = u64::from(word(body, at)?);
                let label = name(body, strings + u64::from(word(body, at + 4)?))?;
                at += 8;
                if at + length > size as u64 {
                    return None;
                }
                seen.push(Seen {
                    path: if open.is_empty() {
                        "/".to_owned()
                    } else {
                        open.join("/")
                    },
                    name: label,
                    at: at as usize,
                    length: length as usize,
                });
                at += (length + 3) & !3;
            }
            4 => {}
            9 => return open.is_empty().then_some(seen),
            _ => return None,
        }
    }
}

fn judge(image: &[u8]) -> Option<Vec<u32>> {
    let model = walk(image);
    assert_eq!(
        is_fit(image),
        image.len() >= 40 && image.starts_with(&[0xd0, 0x0d, 0xfe, 0xed])
    );
    if let Ok(size) = fdt_size(image) {
        assert!(is_fit(image) && size >= 40);
        assert_eq!(size as u64, u64::from(word(image, 4).unwrap()));
    }
    let found = properties(image).ok().map(|list| {
        list.iter()
            .map(|entry| {
                let at = entry.value.as_ptr() as usize - image.as_ptr() as usize;
                assert!(at + entry.value.len() <= image.len());
                Seen {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    at,
                    length: entry.value.len(),
                }
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(found, model, "the two FIT readers differ");
    let versions = model.and_then(|seen| {
        seen.iter()
            .filter(|entry| entry.name == VERSION)
            .map(|entry| {
                let raw: [u8; 4] = image[entry.at..entry.at + entry.length].try_into().ok()?;
                Some(u32::from_be_bytes(raw))
            })
            .collect::<Option<Vec<u32>>>()
    });
    assert_eq!(anti_rollback(image).ok(), versions);
    versions
}

fn grow(source: &mut Source) -> (Vec<u8>, Option<Option<Vec<u32>>>) {
    let put = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&value.to_be_bytes());
    let mut structure = Vec::new();
    let mut strings = Vec::new();
    let mut depth = 0usize;
    let mut sound = true;
    let mut versions = Vec::new();
    for _ in 0..source.below(48) {
        let kind = source.byte() % 8;
        match kind {
            0 | 1 => {
                put(&mut structure, 1);
                structure.extend_from_slice(source.pick(&NODES));
                structure.push(0);
                structure.resize(structure.len().next_multiple_of(4), 0);
                depth += 1;
                sound &= depth <= 32;
            }
            2 if depth > 0 => {
                put(&mut structure, 2);
                depth -= 1;
            }
            3..=5 => {
                let label = if kind == 5 {
                    source.pick(&NAMES)
                } else {
                    VERSION
                };
                let value = match kind {
                    3 => source.array::<4>().to_vec(),
                    _ => source.block().to_vec(),
                };
                if label == VERSION {
                    match <[u8; 4]>::try_from(&value[..]) {
                        Ok(raw) => versions.push(u32::from_be_bytes(raw)),
                        Err(_) => sound = false,
                    }
                }
                put(&mut structure, 3);
                put(&mut structure, value.len() as u32);
                put(&mut structure, strings.len() as u32);
                strings.extend_from_slice(label.as_bytes());
                strings.push(0);
                structure.extend_from_slice(&value);
                structure.resize(structure.len().next_multiple_of(4), 0);
            }
            _ => put(&mut structure, 4),
        }
    }
    for _ in 0..depth {
        put(&mut structure, 2);
    }
    put(&mut structure, 9);
    let first = 40 + source.below(3) * 4;
    let total = first + structure.len() + strings.len();
    let mut out = Vec::new();
    for value in [
        0xd00d_feed,
        total,
        first,
        first + structure.len(),
        0,
        17,
        16,
        0,
        strings.len(),
        structure.len(),
    ] {
        put(&mut out, value as u32);
    }
    out.resize(first, 0);
    out.extend_from_slice(&structure);
    out.extend_from_slice(&strings);
    out.extend_from_slice(source.block());
    let whole = match source.byte() % 4 {
        0 => true,
        1 => {
            let at = source.below(10) * 4;
            let value = source.number() as u32;
            out[at..at + 4].copy_from_slice(&value.to_be_bytes());
            false
        }
        2 => {
            let at = source.below(out.len());
            out[at] ^= 1 << (source.byte() % 8);
            false
        }
        _ => {
            out.truncate(source.below(out.len()));
            false
        }
    };
    let known = whole.then(|| sound.then_some(versions));
    (out, known)
}

enum Part<'a> {
    Open(&'a str),
    Value(&'a str, &'a [u8]),
    Close,
}

fn tree(parts: &[Part]) -> Vec<u8> {
    let mut structure = Vec::new();
    let mut strings = Vec::new();
    let put =
        |out: &mut Vec<u8>, value: usize| out.extend_from_slice(&(value as u32).to_be_bytes());
    for part in parts {
        match part {
            Part::Open(name) => {
                put(&mut structure, 1);
                structure.extend_from_slice(name.as_bytes());
                structure.push(0);
            }
            Part::Value(name, value) => {
                put(&mut structure, 3);
                put(&mut structure, value.len());
                put(&mut structure, strings.len());
                structure.extend_from_slice(value);
                strings.extend_from_slice(name.as_bytes());
                strings.push(0);
            }
            Part::Close => put(&mut structure, 2),
        }
        structure.resize(structure.len().next_multiple_of(4), 0);
    }
    put(&mut structure, 9);
    let names = 40 + structure.len();
    let mut out = Vec::new();
    for value in [
        0xd00d_feed,
        names + strings.len(),
        40,
        names,
        0,
        17,
        16,
        0,
        strings.len(),
        structure.len(),
    ] {
        put(&mut out, value);
    }
    out.extend_from_slice(&structure);
    out.extend_from_slice(&strings);
    out
}

fn versioned(versions: &[u32]) -> Vec<u8> {
    let names: Vec<String> = (1..=versions.len())
        .map(|at| format!("conf-{at}"))
        .collect();
    let numbers: Vec<[u8; 4]> = versions
        .iter()
        .map(|version| version.to_be_bytes())
        .collect();
    let mut parts = vec![Part::Open(""), Part::Open("configurations")];
    for (name, number) in names.iter().zip(&numbers) {
        parts.extend([Part::Open(name), Part::Value(VERSION, number), Part::Close]);
    }
    parts.extend([Part::Close, Part::Close]);
    tree(&parts)
}

const MAGIC: &[u8] = b"OpenDot U-Boot 1";
const LOAD: u32 = 0x44e0_0000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    Clean,
    HashCrc,
    HashWrong,
    HashUnknown,
    HashIncomplete,
    HashMissing,
    Foreign,
    ForeignNode,
    LoadAddress,
    NoArm,
    BadBranch,
    Version,
    Undeclared,
    Declared,
    NoFirst,
    Trailing,
    TooShort,
    TooLong,
    Sequence,
    Slot,
    Label,
    Id,
    Twice,
    Outside,
    AtEnd,
}

const FAULTS: [Fault; 25] = [
    Fault::Clean,
    Fault::HashCrc,
    Fault::HashWrong,
    Fault::HashUnknown,
    Fault::HashIncomplete,
    Fault::HashMissing,
    Fault::Foreign,
    Fault::ForeignNode,
    Fault::LoadAddress,
    Fault::NoArm,
    Fault::BadBranch,
    Fault::Version,
    Fault::Undeclared,
    Fault::Declared,
    Fault::NoFirst,
    Fault::Trailing,
    Fault::TooShort,
    Fault::TooLong,
    Fault::Sequence,
    Fault::Slot,
    Fault::Label,
    Fault::Id,
    Fault::Twice,
    Fault::Outside,
    Fault::AtEnd,
];

struct Stamp {
    slot: u8,
    sequence: u32,
    label: [u8; 11],
}

fn raw_sum(data: &[u8]) -> Vec<u8> {
    unhex(&sha(data)).unwrap()
}

fn loader(body: &[u8], stamp: Option<&Stamp>, fault: Fault) -> Vec<u8> {
    let mut out = vec![0u8; 72];
    let branch: u32 = if fault == Fault::BadBranch {
        0x1500_0012
    } else {
        0x1400_0012
    };
    out[..4].copy_from_slice(&branch.to_le_bytes());
    out[56..60].copy_from_slice(if fault == Fault::NoArm {
        b"ARMx"
    } else {
        b"ARMd"
    });
    out[64..72].copy_from_slice(&u64::from(LOAD).to_le_bytes());
    out.extend_from_slice(body);
    if fault == Fault::AtEnd {
        out.extend_from_slice(MAGIC);
        return out;
    }
    let Some(stamp) = stamp else {
        return out;
    };
    let at = out.len();
    let mut area = [0u8; 64];
    area[..16].copy_from_slice(MAGIC);
    area[16..20].copy_from_slice(&stamp.sequence.to_le_bytes());
    area[20] = stamp.slot;
    area[21..32].copy_from_slice(&stamp.label);
    out.extend_from_slice(&area);
    out.extend_from_slice(&[7; 5]);
    let mut id = raw_sum(&out);
    if fault == Fault::Id {
        id[0] ^= 1;
    }
    out[at + 32..at + 64].copy_from_slice(&id);
    out
}

fn fit(size: usize, loader: &[u8], fault: Fault) -> Vec<u8> {
    let load = LOAD.to_be_bytes();
    let bent = (LOAD + 4).to_be_bytes();
    let version = plan().anti_rollback_version.to_be_bytes();
    let wrong = (plan().anti_rollback_version + 1).to_be_bytes();
    let mut sum = raw_sum(loader);
    let mut algo: &[u8] = b"sha256\0";
    match fault {
        Fault::HashCrc => {
            algo = b"crc32\0";
            sum = crc32(loader).to_be_bytes().to_vec();
        }
        Fault::HashWrong => sum[0] ^= 1,
        Fault::HashUnknown => algo = b"sha512\0",
        _ => {}
    }
    let note: &[u8] = match fault {
        Fault::Twice | Fault::Outside => MAGIC,
        _ => b"u-boot\0",
    };
    let mut parts = vec![
        Part::Open(""),
        Part::Value("timestamp", &[0; 4]),
        Part::Value("description", note),
        Part::Value("#address-cells", &[0, 0, 0, 1]),
        Part::Open("images"),
        Part::Open("kernel-1"),
        Part::Value("description", b"loader\0"),
        Part::Value("data", loader),
        Part::Value("type", b"kernel\0"),
        Part::Value("arch", b"arm64\0"),
        Part::Value("os", b"u-boot\0"),
        Part::Value("compression", b"none\0"),
        Part::Value(
            "load",
            if fault == Fault::LoadAddress {
                &bent
            } else {
                &load
            },
        ),
        Part::Value("entry", &load),
    ];
    if fault == Fault::Foreign {
        parts.push(Part::Value("foo", b"x\0"));
    }
    if fault != Fault::HashMissing {
        parts.push(Part::Open("hash-1"));
        if fault != Fault::HashIncomplete {
            parts.push(Part::Value("algo", algo));
        }
        parts.extend([Part::Value("value", &sum), Part::Close]);
    }
    parts.push(Part::Close);
    if fault == Fault::ForeignNode {
        parts.extend([Part::Open("extra"), Part::Close]);
    }
    parts.extend([
        Part::Close,
        Part::Open("configurations"),
        Part::Value("default", b"conf-1\0"),
        Part::Open(if fault == Fault::NoFirst {
            "conf-2"
        } else {
            "conf-1"
        }),
        Part::Value("description", b"one\0"),
        Part::Value("kernel", b"kernel-1\0"),
        Part::Value(
            VERSION,
            if fault == Fault::Version {
                &wrong
            } else {
                &version
            },
        ),
        Part::Close,
    ]);
    if matches!(fault, Fault::Undeclared | Fault::Declared) {
        parts.push(Part::Open("conf-2"));
        if fault == Fault::Declared {
            parts.push(Part::Value(VERSION, &version));
        }
        parts.push(Part::Close);
    }
    parts.extend([Part::Close, Part::Close]);
    let mut out = tree(&parts);
    let total = out.len();
    out.resize(size, 0);
    if fault == Fault::Trailing {
        out[size - 1] = 1;
    }
    match fault {
        Fault::TooShort => out.truncate(size - 1),
        Fault::TooLong => out.push(0),
        _ => {}
    }
    assert!(total < size);
    out
}

fn accepted(fault: Fault, stamped: bool) -> bool {
    match fault {
        Fault::Clean | Fault::HashCrc => true,
        Fault::HashWrong
        | Fault::HashUnknown
        | Fault::HashIncomplete
        | Fault::Version
        | Fault::Undeclared
        | Fault::NoFirst
        | Fault::Trailing
        | Fault::TooShort
        | Fault::TooLong
        | Fault::Twice
        | Fault::Outside
        | Fault::AtEnd => false,
        Fault::HashMissing
        | Fault::Foreign
        | Fault::ForeignNode
        | Fault::LoadAddress
        | Fault::NoArm
        | Fault::BadBranch
        | Fault::Declared
        | Fault::Sequence
        | Fault::Slot
        | Fault::Label
        | Fault::Id => !stamped,
    }
}

fn uboot_files(source: &mut Source) {
    let plan = plan();
    let size = plan.capacity("uboot_a").unwrap();
    let mut body = source.block().to_vec();
    if body.windows(MAGIC.len()).any(|window| window == MAGIC) {
        body.clear();
    }
    let stamped = source.bool();
    let mut fault = source.pick(&FAULTS);
    if !stamped
        && matches!(
            fault,
            Fault::Sequence | Fault::Slot | Fault::Label | Fault::Id
        )
    {
        fault = Fault::Clean;
    }
    let mut stamp = Stamp {
        slot: b'a',
        sequence: source.u32().max(1),
        label: *b"stable-1\0\0\0",
    };
    match fault {
        Fault::Sequence => stamp.sequence = 0,
        Fault::Slot => stamp.slot = source.pick(&[b'c', b'A', 0]),
        Fault::Label => {
            stamp.label = match source.byte() % 4 {
                0 => [0; 11],
                1 => *b"two words\0\0",
                2 => *b"ab\0cd\0\0\0\0\0\0",
                _ => [0xc3; 11],
            }
        }
        _ => {}
    }
    let file = |own: &Stamp, body: &[u8], fault: Fault| {
        let own = (stamped && fault != Fault::Outside).then_some(own);
        fit(size, &loader(body, own, fault), fault)
    };
    let data = file(&stamp, &body, fault);
    let verdict = inspect_uboot(plan, &data);
    let single = inspect_single(plan, &data);
    if !accepted(fault, stamped) {
        assert_eq!(verdict.unwrap_err().code, "E_PACKAGE");
        assert_eq!(single.unwrap_err().code, "E_PACKAGE");
        return;
    }
    if !stamped {
        assert!(verdict.unwrap().is_none());
        single.unwrap();
        return;
    }
    let found = verdict.unwrap().expect("a stamped file has a stamp");
    assert_eq!(found.slot, Slot::A);
    assert_eq!(found.sequence, stamp.sequence);
    assert_eq!(found.label, "stable-1");
    let whole = loader(&body, Some(&stamp), fault);
    let at = 72 + body.len();
    assert_eq!(found.id, hex(&whole[at + 32..at + 64]));
    assert!(
        single
            .unwrap_err()
            .text
            .contains("one half of a stamped pair")
    );
    let other = Stamp {
        slot: b'b',
        sequence: stamp.sequence,
        label: stamp.label,
    };
    let second = file(&other, &body, fault);
    let (first, last) = inspect_pair(plan, &data, &second).expect("the two halves are a pair");
    assert_eq!((first.slot, last.slot), (Slot::A, Slot::B));
    assert_eq!(
        (first.sequence, first.label.as_str()),
        (last.sequence, last.label.as_str())
    );
    assert_ne!(first.id, last.id);
    assert!(inspect_pair(plan, &second, &data).is_err());
    assert!(inspect_pair(plan, &data, &data).is_err());
    let later = Stamp {
        sequence: stamp.sequence.wrapping_add(1).max(1),
        slot: b'b',
        label: stamp.label,
    };
    assert!(inspect_pair(plan, &data, &file(&later, &body, fault)).is_err());
    let named = Stamp {
        label: *b"stable-2\0\0\0",
        slot: b'b',
        sequence: stamp.sequence,
    };
    assert!(inspect_pair(plan, &data, &file(&named, &body, fault)).is_err());
    let mut changed = body.clone();
    changed.push(source.byte());
    assert!(inspect_pair(plan, &data, &file(&other, &changed, fault)).is_err());
    assert!(inspect_pair(plan, &data, &vec![0; size]).is_err());
}

pub fn fdt(data: &[u8]) {
    let mut source = Source::new(data);
    match source.byte() % 3 {
        0 => {
            judge(source.rest());
        }
        1 => {
            let (image, known) = grow(&mut source);
            let found = judge(&image);
            if let Some(expected) = known {
                assert_eq!(found, expected, "the FIT reader lost or made up a version");
            }
            let versions: Vec<u32> = (0..source.below(5)).map(|_| source.u32()).collect();
            assert_eq!(judge(&versioned(&versions)), Some(versions));
        }
        _ => uboot_files(&mut source),
    }
}

fn sum(data: &[u8]) -> u32 {
    let mut state = u32::MAX;
    for byte in data {
        state ^= u32::from(*byte);
        for _ in 0..8 {
            state = (state >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(state & 1));
        }
    }
    !state
}

fn little(data: &[u8]) -> u64 {
    data.iter()
        .rev()
        .fold(0, |total, byte| total << 8 | u64::from(*byte))
}

fn slot_record(data: &[u8]) -> Option<SlotRecord> {
    let head = data.get(..64)?;
    let framed = little(&head[..4]) == 0x5242_444f
        && little(&head[4..6]) == 1
        && little(&head[6..8]) == 64
        && little(&head[60..]) == u64::from(sum(&head[..60]));
    let seq = little(&head[8..12]) as u32;
    let (active, flags, max_fail) = (head[12], head[13], head[14]);
    let valid = framed
        && (1..=0xffff_fffe).contains(&seq)
        && active <= 1
        && flags >> active & 1 == 1
        && (1..=7).contains(&max_fail);
    valid.then(|| SlotRecord {
        seq,
        active: if active == 0 { Slot::A } else { Slot::B },
        flags,
        max_fail,
        build_a: hex(&head[24..32]),
        build_b: hex(&head[32..40]),
    })
}

fn two_copies(image: &[u8], leb: usize) -> Option<SlotRecord> {
    let first = image.get(..64)?;
    let second = image.get(leb..leb + 64)?;
    (first == second).then(|| slot_record(first)).flatten()
}

fn build(source: &mut Source) -> String {
    match source.byte() % 8 {
        0 => String::from_utf8_lossy(source.block()).into_owned(),
        1 => hex(source.block()),
        2 => hex(&source.array::<8>()).to_uppercase(),
        _ => hex(&source.array::<8>()),
    }
}

fn lower_hex(text: &str) -> bool {
    text.len() == 16
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn squash(head: &[u8]) -> Option<usize> {
    if head.len() < 96 || !head.starts_with(b"hsqs") {
        return None;
    }
    let used = little(&head[40..48]);
    (96..=0x4000_0000)
        .contains(&used)
        .then(|| (used as usize).next_multiple_of(4096))
}

fn written(source: &mut Source) {
    let record = SlotRecord {
        seq: source.number() as u32,
        active: if source.bool() { Slot::B } else { Slot::A },
        flags: source.byte(),
        max_fail: source.byte(),
        build_a: build(source),
        build_b: build(source),
    };
    let time = source.number();
    let fits = (1..=0xffff_fffe).contains(&record.seq)
        && lower_hex(&record.build_a)
        && lower_hex(&record.build_b);
    let Ok(raw) = encode_record(&record, time) else {
        assert!(!fits, "a sound record was refused");
        assert!(record_image(&record, 64).is_err());
        return;
    };
    assert!(fits, "a record that cannot be stored was written");
    assert_eq!(raw.len(), 64);
    assert_eq!(little(&raw[16..24]), time);
    let read = decode_record(&raw);
    assert_eq!(read, slot_record(&raw));
    let bit = usize::from(record.active == Slot::B);
    let starts = record.flags >> bit & 1 == 1 && (1..=7).contains(&record.max_fail);
    assert_eq!(read, starts.then(|| record.clone()));
    let mut bent = raw.clone();
    let at = source.below(64);
    bent[at] ^= 1 << (source.byte() % 8);
    assert_eq!(decode_record(&bent), None, "a changed record was accepted");
    let leb = 64 + source.below(4096);
    let mut image = record_image(&record, leb).unwrap();
    assert_eq!(image.len(), leb * 2);
    assert!(image[64..leb].iter().all(|byte| *byte == 0xff));
    assert_eq!(read_record(&image, leb), read);
    let at = source.below(128);
    let at = if at < 64 { at } else { leb + at - 64 };
    image[at] ^= 1 << (source.byte() % 8);
    assert_eq!(read_record(&image, leb), None, "one copy was enough");
}

fn planned(source: &mut Source) {
    let plan = plan();
    let names: Vec<&String> = plan.records.keys().collect();
    let spec = &plan.records[source.pick(&names)];
    let present = source.number() as u32;
    let builds = Builds {
        old_a: hex(&source.array::<8>()),
        old_b: hex(&source.array::<8>()),
        new_a: hex(&source.array::<8>()),
        new_b: hex(&source.array::<8>()),
    };
    let pair = source.bool();
    let steps = plan.steps_for(pair);
    assert!(!steps.is_empty());
    let position = source.below(steps.len());
    assert_eq!(plan.step_at(position, pair).id, steps[position].id);
    let step = &steps[position];
    let expected = plan.expected_at(position, pair);
    assert!(!expected.records.is_empty());
    for volume in step.writes() {
        assert!(!expected.volumes.contains_key(volume));
        assert!(volume == "cache" || plan.writable.iter().any(|name| name == volume));
    }
    assert_eq!(
        step.handles_uboot(),
        step.writes().iter().any(|name| name.starts_with("uboot_"))
            || step.kind == StepKind::VerifyPair
    );
    assert_eq!(
        step.kind == StepKind::WritePair,
        step.writes() == ["uboot_a", "uboot_b"]
    );
    assert_eq!(
        steps.iter().any(|step| step.kind == StepKind::WritePair),
        pair
    );
    let record = plan_record(spec, present, &builds);
    let wanted = u64::from(present) + u64::from(spec.offset);
    assert_eq!(u64::from(record.seq), wanted.min(u64::from(u32::MAX)));
    assert_eq!(record.active, spec.active);
    assert_eq!(record.flags & 4, 4);
    assert_eq!(record.flags & 1 == 1, spec.a.is_some());
    assert_eq!(record.flags & 2 == 2, spec.b.is_some());
    let stored = encode_record(&record, 0);
    assert_eq!(stored.is_ok(), (1..=0xffff_fffe).contains(&wanted));
    if let Ok(raw) = stored {
        let read = decode_record(&raw);
        let bit = usize::from(record.active == Slot::B);
        assert_eq!(read.is_some(), record.flags >> bit & 1 == 1);
    }
}

pub fn record(data: &[u8]) {
    let mut source = Source::new(data);
    match source.byte() % 4 {
        0 => {
            let leb = source.below(512);
            let image = source.rest();
            assert_eq!(decode_record(image), slot_record(image));
            assert_eq!(read_record(image, leb), two_copies(image, leb));
            assert_eq!(crc32(image), sum(image));
        }
        1 => written(&mut source),
        2 => planned(&mut source),
        _ => {
            let mut image = source.rest().to_vec();
            if image.len() >= 48 && source.rest()[0] & 1 == 1 {
                image[..4].copy_from_slice(b"hsqs");
                let used = little(&image[40..48]) % 0x3000;
                image[40..48].copy_from_slice(&used.to_le_bytes());
            }
            let length = squash(&image);
            assert_eq!(squashfs_length(&image).ok(), length);
            let whole = length.filter(|used| {
                *used <= image.len() && image[*used..].iter().all(|byte| *byte == 0xff)
            });
            assert_eq!(
                build_id(&image).ok(),
                whole.map(|used| sha(&image[..used])[..16].to_owned())
            );
        }
    }
}
