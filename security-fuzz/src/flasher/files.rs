use crate::scratch::Scratch;
use crate::source::Source;
use opendot_flasher::core::backup::{
    backup_size, ecc_offsets, part_path, read_manifest, ubi_source, verify_backup,
};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::journal::{
    FileEntry, Journal, Manifest, MtdInfo, PackageChoice, Part, ReportEntry, check_journal,
    new_journal, read_journal, write_journal,
};
use opendot_flasher::core::package::{Build, Half, Halves};
use opendot_flasher::core::plan::Plan;
use opendot_flasher::core::plan::{Slot, StepKind};
use opendot_flasher::core::record::{SlotRecord, decode_record, encode_record};
use opendot_flasher::core::store::{Digest, Store};
use opendot_flasher::core::ubi::RawSource;
use serde_json::Value;
use std::collections::BTreeMap;

const CHUNK: u64 = 64;
const PAGE: u64 = 16;
const OOB: u64 = 4;
const HUGE: [u64; 8] = [0, 1, 65, 1 << 32, 1 << 40, 1 << 62, u64::MAX - 1, u64::MAX];

fn small() -> Plan {
    let mut plan = super::plan().clone();
    plan.limits.nand_chunk = CHUNK as usize;
    plan.limits.page = PAGE as usize;
    plan.limits.oob = OOB as usize;
    plan.limits.peb = 32;
    plan.device.mtd_count = 2;
    plan.device.ubi_mtd = 1;
    plan
}

fn bend(source: &mut Source, manifest: &mut Manifest, files: &mut BTreeMap<String, Vec<u8>>) {
    let huge = source.pick(&HUGE);
    let at = source.below(manifest.parts.len().max(1));
    let side = source.below(2);
    match source.byte() % 24 {
        0 => manifest.version = source.pick(&[0, 2]),
        1 => manifest.complete = false,
        2..7 if side < manifest.mtds.len() => {
            let mtd = &mut manifest.mtds[side];
            match source.byte() % 5 {
                0 => mtd.size = huge,
                1 => mtd.write = huge,
                2 => mtd.oob = huge,
                3 => mtd.erase = huge,
                _ => mtd.index = source.u32(),
            }
        }
        7 => drop(manifest.mtds.pop()),
        8 if side < manifest.mtds.len() => manifest.mtds.push(manifest.mtds[side].clone()),
        9 => manifest.mtds.clear(),
        10 if !manifest.parts.is_empty() => drop(manifest.parts.remove(at)),
        11 if !manifest.parts.is_empty() => manifest.parts.push(manifest.parts[at].clone()),
        12 if !manifest.parts.is_empty() => manifest.parts.swap(0, at),
        13..20 if !manifest.parts.is_empty() => {
            let part = &mut manifest.parts[at];
            match source.byte() % 8 {
                0 => part.mtd = source.u32(),
                1 => part.index = source.u32(),
                2 => part.offset = huge,
                3 => part.length = huge,
                4 => part.bytes = huge,
                5 => part.sha256 = sha(source.block()),
                6 => part.sha256 = part.sha256.to_uppercase(),
                _ => part.ecc.push(huge),
            }
        }
        20 => {
            let name = part_path(source.below(3) as u32, source.below(3) as u32);
            match source.byte() % 3 {
                0 => drop(files.remove(&name)),
                1 => drop(files.insert(name, source.block().to_vec())),
                _ => {
                    if let Some(data) = files.get_mut(&name)
                        && !data.is_empty()
                    {
                        let spot = source.below(data.len());
                        data[spot] ^= 1 << source.below(8);
                    }
                }
            }
        }
        _ => {}
    }
}

fn wanted(manifest: &Manifest) -> Option<Vec<(u32, u32, u64, u64)>> {
    let mut out = Vec::new();
    for mtd in &manifest.mtds {
        let count = u128::from(mtd.size).div_ceil(u128::from(CHUNK));
        if out.len() as u128 + count > manifest.parts.len() as u128 {
            return None;
        }
        for index in 0..count as u64 {
            let length = CHUNK.min(mtd.size - index * CHUNK);
            out.push((mtd.index, index as u32, index * CHUNK, length));
        }
    }
    (out.len() == manifest.parts.len()).then_some(out)
}

fn readable(manifest: &Manifest) -> bool {
    let whole = |mtd: &MtdInfo| mtd.size != 0 && mtd.erase != 0 && mtd.write != 0 && mtd.oob != 0;
    let hex = |part: &Part| {
        part.sha256.len() == 64
            && part
                .sha256
                .bytes()
                .all(|byte| b"0123456789abcdef".contains(&byte))
    };
    manifest.version == 1 && manifest.mtds.iter().all(whole) && manifest.parts.iter().all(hex)
}

fn fine(manifest: &Manifest, files: &BTreeMap<String, Vec<u8>>) -> bool {
    if !readable(manifest) || !manifest.complete || manifest.mtds.len() != 2 {
        return false;
    }
    let Some(wanted) = wanted(manifest) else {
        return false;
    };
    manifest.parts.iter().zip(wanted).all(|(part, want)| {
        (part.mtd, part.index, part.offset, part.length) == want
            && part.bytes == part.length + part.length / PAGE * OOB
            && files
                .get(&part_path(part.mtd, part.index))
                .is_some_and(|data| data.len() as u64 == part.bytes && sha(data) == part.sha256)
    })
}

pub fn manifest(data: &[u8]) {
    let mut source = Source::new(data);
    let plan = small();
    let mut files = BTreeMap::new();
    let mut manifest = Manifest {
        version: 1,
        mtds: Vec::new(),
        parts: Vec::new(),
        complete: true,
    };
    for index in 0..2u32 {
        let size = 32 * (1 + source.below(5) as u64);
        manifest.mtds.push(MtdInfo {
            index,
            size,
            erase: 32,
            write: PAGE,
            oob: OOB,
            name: source.pick(&["boot", "ubi0"]).to_owned(),
        });
        for part in 0..size.div_ceil(CHUNK) {
            let length = CHUNK.min(size - part * CHUNK);
            let bytes = length + length / PAGE * OOB;
            let fill = source.byte();
            let content: Vec<u8> = (0..bytes).map(|at| fill.wrapping_add(at as u8)).collect();
            manifest.parts.push(Part {
                mtd: index,
                index: part as u32,
                offset: part * CHUNK,
                length,
                bytes,
                sha256: sha(&content),
                ecc: vec![source.number()],
                boot: "boot".to_owned(),
            });
            files.insert(part_path(index, part as u32), content);
        }
    }
    for _ in 0..source.below(4) {
        bend(&mut source, &mut manifest, &mut files);
    }
    let mut text = serde_json::to_string(&manifest).expect("a manifest is plain data");
    let raw = source.byte() < 16;
    if raw {
        let spot = source.below(text.len());
        let piece = source.pick(&[
            "}",
            "{",
            "\"",
            "1e9",
            "-1",
            "null",
            ",",
            "18446744073709551616",
        ]);
        if text.is_char_boundary(spot) {
            text.insert_str(spot, piece);
        }
    }
    let folder = Scratch::new().expect("a new folder");
    let store = Store::open_session(folder.path()).expect("a new folder opens");
    let absent = source.byte() < 8;
    if !absent {
        store
            .save("backup/manifest.json", text.as_bytes())
            .expect("saved");
    }
    for (name, content) in &files {
        store.save(name, content).expect("saved");
    }
    let parsed: Option<Manifest> = serde_json::from_str(&text).ok();
    let known = parsed.filter(|_| !absent);
    let read = read_manifest(&store);
    match &known {
        Some(known) if readable(known) => assert_eq!(read.ok().flatten().as_ref(), Some(known)),
        Some(_) => assert!(read.is_err_and(|stop| stop.code == "E_SESSION")),
        None if absent => assert!(read.is_ok_and(|found| found.is_none())),
        None => assert!(read.is_err_and(|stop| stop.code == "E_SESSION")),
    }
    let mut seen = Vec::new();
    let found = verify_backup(&plan, &store, &mut |done, total| seen.push((done, total)));
    let sound = known.as_ref().is_some_and(|known| fine(known, &files));
    assert_eq!(found.is_ok(), sound, "{text}");
    assert!(
        seen.windows(2)
            .all(|pair| pair[0].0 <= pair[1].0 && pair[0].1 == pair[1].1)
    );
    let Some(known) = known else {
        return;
    };
    if known.mtds.iter().any(|mtd| mtd.write == 0) {
        return;
    }
    let size = backup_size(&known.mtds);
    let total = known.mtds.iter().fold(0u128, |sum, mtd| {
        sum + u128::from(mtd.size)
            + u128::from(mtd.size) / u128::from(mtd.write) * u128::from(mtd.oob)
    });
    assert_eq!(u128::from(size), total.min(u128::from(u64::MAX)));
    if let Ok(found) = found {
        assert_eq!(found, known);
        assert_eq!(seen.len(), known.parts.len());
        let done: u64 = known.parts.iter().map(|part| part.bytes).sum();
        assert_eq!(seen.last().copied().unwrap_or((done, size)), (done, size));
        let ubi = ubi_source(&plan, &store, &known).expect("a whole backup has the partition");
        assert_eq!(ubi.pebs() as u64, known.mtds[1].size / 32);
        let (offset, length) = (source.below(260) as u64, source.below(100));
        let part = CHUNK + CHUNK / PAGE * OOB;
        let start = (offset % part) as usize;
        let wanted = files
            .get(&part_path(known.mtds[1].index, (offset / part) as u32))
            .and_then(|file| file.get(start..start + length));
        assert_eq!(ubi.read(offset, length).ok().as_deref(), wanted);
        let ecc: Vec<u64> = known
            .parts
            .iter()
            .filter(|part| part.mtd == 1)
            .flat_map(|part| part.ecc.iter().copied())
            .collect();
        assert_eq!(ecc_offsets(&plan, &known), ecc);
    }
}

const SAFE: u64 = 9_007_199_254_740_991;

fn digest(source: &mut Source) -> (String, bool) {
    let sound = sha(&[source.byte()]);
    match source.byte() {
        0..208 => (sound, true),
        208..224 => (sound.to_uppercase(), false),
        224..240 => (sound[1..].to_owned(), false),
        _ => (String::new(), false),
    }
}

fn written(source: &mut Source, plan: &Plan) -> (Journal, bool, bool) {
    let mut journal = new_journal();
    let mut fine = true;
    let mut chosen = true;
    journal.nonce = match source.byte() {
        0..208 => "0123456789abcdef",
        208..224 => "0123456789ABCDEF",
        224..240 => "0123456789abcde",
        _ => "0123456789abcdef0",
    }
    .to_owned();
    fine &= journal.nonce == "0123456789abcdef";
    journal.revision = source.number();
    fine &= journal.revision <= SAFE;
    journal.position = source.below(plan.forward.len());
    journal.started = source.bool();
    let skipped = source.below(64);
    for (at, step) in plan.forward.iter().enumerate() {
        if step.kind != StepKind::Report {
            continue;
        }
        if at == skipped {
            fine &= at >= journal.position;
            continue;
        }
        journal.reports.push(ReportEntry {
            step: step.id.clone(),
            boot: source.pick(&["boot", "1", ""]).to_owned(),
            slot: source.pick(&[Slot::A, Slot::B]),
            seq: source.number() as u32,
            fit: source.bool().then(|| source.pick(&["fit", "0"]).to_owned()),
            mac: source.pick(&["mac", ":"]).to_owned(),
        });
    }
    for index in 0..source.below(3) {
        let (sha256, sound) = digest(source);
        fine &= sound;
        journal.files.insert(
            format!("new/{index}"),
            FileEntry {
                path: source.pick(&["a", "/", ".."]).to_owned(),
                bytes: source.number(),
                sha256,
                full: source.pick(&["0", "f"]).to_owned(),
                fit: None,
            },
        );
    }
    journal.attached = source.bool();
    let mut known = !journal.attached;
    if source.byte() < 192 {
        let (sum, sound) = digest(source);
        journal.volumes.insert("idme_nand".to_owned(), sum);
        journal.idme_peb = (source.byte() < 224).then(|| source.number() as usize);
        known |= sound && journal.idme_peb.is_some();
    }
    fine &= known;
    for name in ["records/first", "old/cache"].iter().take(source.below(3)) {
        let builds = ["0000000000000000", "67452301", "", "674523010000000g", "é"];
        let record = SlotRecord {
            seq: source.number() as u32,
            active: source.pick(&[Slot::A, Slot::B]),
            flags: source.byte(),
            max_fail: source.byte(),
            build_a: source.pick(&builds).to_owned(),
            build_b: source.pick(&builds).to_owned(),
        };
        journal.records.insert((*name).to_owned(), record);
    }
    journal.seq = source.bool().then(|| source.u32());
    if source.bool() {
        let one = |source: &mut Source| {
            let (sha256, sound) = digest(source);
            (
                Digest {
                    bytes: source.number(),
                    sha256,
                    full: "f".to_owned(),
                },
                sound,
            )
        };
        let build = |digest: &Digest| Build {
            version: "v1".to_owned(),
            fit: digest.clone(),
            system: digest.clone(),
        };
        let (first, _) = one(source);
        let (single, single_sound) = one(source);
        let (half_a, half_a_sound) = one(source);
        let (half_b, half_b_sound) = one(source);
        let id = digest(source);
        let half = |digest: Digest, id: String| Half {
            bytes: digest.bytes,
            sha256: digest.sha256,
            full: digest.full,
            id,
        };
        let pair = Halves {
            a: half(half_a, id.0.clone()),
            b: half(half_b, sha(&[7])),
        };
        let (uboot, pair, sound) = match source.byte() % 4 {
            0 => (Some(single), None, single_sound),
            1 => (None, Some(pair), half_a_sound && half_b_sound && id.1),
            2 => (Some(single), Some(pair), false),
            _ => (None, None, false),
        };
        journal.package = Some(PackageChoice {
            a: build(&first),
            b: build(&first),
            uboot,
            pair,
        });
        chosen = sound;
    }
    (journal, fine, chosen)
}

fn odd(source: &mut Source, choices: &[&str]) -> Value {
    serde_json::from_str(source.pick(choices)).expect("a choice is JSON")
}

fn bent(
    source: &mut Source,
    steps: usize,
    value: &mut Value,
    touched: &mut Vec<&'static str>,
) -> Option<bool> {
    const LOOSE: [&str; 12] = [
        "rollback",
        "resume",
        "seq",
        "copy",
        "package",
        "keys",
        "presave",
        "started",
        "mode",
        "verified",
        "records",
        "provision",
    ];
    const BOUND: [&str; 9] = [
        "version", "revision", "nonce", "position", "reports", "files", "volumes", "idmePeb",
        "attached",
    ];
    let loose = source.pick(&LOOSE);
    let bound = source.pick(&BOUND);
    let kind = source.byte() % 12;
    let aimed = match kind {
        5 | 7 => Some(loose),
        6 if source.bool() => Some(loose),
        9 => Some("mode"),
        _ => None,
    };
    if let Some(key) = aimed {
        if touched.contains(&key) {
            return Some(true);
        }
        touched.push(key);
    }
    let fields = value.as_object_mut().expect("a journal is an object");
    let mut set = |key: &str, value: Value| drop(fields.insert(key.to_owned(), value));
    match kind {
        0 => {
            *value = odd(source, &["[]", "\"{}\"", "1", "null", "[{}]"]);
            Some(false)
        }
        1 => {
            set(
                "version",
                odd(
                    source,
                    &["0", "2", "\"1\"", "1.0", "-1", "null", "4294967297"],
                ),
            );
            Some(false)
        }
        2 => {
            let far = odd(
                source,
                &["null", "18446744073709551615", "-1", "\"0\"", "0.0"],
            );
            set(
                "position",
                if far.is_null() {
                    Value::from(steps)
                } else {
                    far
                },
            );
            Some(false)
        }
        3 => {
            set(
                "nonce",
                odd(source, &["1", "null", "[\"0123456789abcdef\"]"]),
            );
            Some(false)
        }
        4 => {
            set(
                &format!("x{}", source.text(&["extra", "version", "idmePeb", " "])),
                Value::from(1),
            );
            Some(true)
        }
        5 => {
            fields.shift_remove(loose);
            None
        }
        6 => {
            let key = if aimed.is_some() { loose } else { bound };
            set(
                key,
                odd(source, &["{\"a\":[1,\"b\"]}", "[[]]", "1.5", "-1"]),
            );
            Some(false)
        }
        7 => {
            set(loose, Value::Null);
            (!LOOSE[..7].contains(&loose)).then_some(false)
        }
        8 => {
            set(
                "revision",
                odd(source, &["-1", "1.5", "\"1\"", "9007199254740992", "null"]),
            );
            Some(false)
        }
        9 => {
            set(
                "mode",
                odd(source, &["\"sideways\"", "\"Forward\"", "0", "null"]),
            );
            Some(false)
        }
        10 if bound != "idmePeb" => {
            set(bound, Value::Null);
            Some(false)
        }
        _ => Some(true),
    }
}

pub fn journal(data: &[u8]) {
    let mut source = Source::new(data);
    let plan = super::plan();
    let (written, mut fine, chosen) = written(&mut source, plan);
    let mut value = serde_json::to_value(&written).expect("a journal is plain data");
    let mut exact = true;
    let mut touched = Vec::new();
    for _ in 0..source.below(3) {
        if !value.is_object() {
            break;
        }
        match bent(&mut source, plan.forward.len(), &mut value, &mut touched) {
            Some(kept) => fine &= kept,
            None => exact = false,
        }
    }
    fine &= chosen || value.get("package").is_none_or(Value::is_null);
    let found = check_journal(plan, value.clone());
    assert_eq!(
        found.as_ref().err().map(|stop| stop.code.as_str()),
        (!fine).then_some("E_SESSION"),
        "{value}"
    );
    let folder = Scratch::new().expect("a new folder");
    let store = Store::open_session(folder.path()).expect("a new folder opens");
    assert_eq!(read_journal(plan, &store).ok(), Some(None));
    let mut text = serde_json::to_vec(&value).expect("a value is plain data");
    let cut = source.byte();
    if cut >= 240 {
        text.truncate(text.len() - 1);
        fine = false;
    } else if cut >= 224 {
        text.push(0xff);
        fine = false;
    }
    store.save("session.json", &text).expect("saved");
    let read = read_journal(plan, &store);
    assert_eq!(
        read.as_ref().err().map(|stop| stop.code.as_str()),
        (!fine).then_some("E_SESSION")
    );
    let Ok(Some(read)) = read else {
        return;
    };
    assert_eq!(Ok(&read), found.as_ref());
    if exact {
        assert_eq!(read, written);
    }
    assert!(read.version == 1 && read.position < plan.forward.len() && read.revision <= SAFE);
    write_journal(&store, &read).expect("saved");
    assert_eq!(
        read_journal(plan, &store).ok().flatten().as_ref(),
        Some(&read)
    );
    for record in read.records.values() {
        let hex =
            |build: &str| build.len() == 16 && build.bytes().all(|byte| byte.is_ascii_hexdigit());
        let encoded = encode_record(record, 0);
        let sound =
            (1..=0xffff_fffe).contains(&record.seq) && hex(&record.build_a) && hex(&record.build_b);
        assert_eq!(encoded.is_ok(), sound);
        if let Ok(encoded) = encoded {
            let kept = (record.flags >> u8::from(record.active == Slot::B)) & 1 == 1
                && (1..=7).contains(&record.max_fail);
            assert_eq!(decode_record(&encoded), kept.then(|| record.clone()));
        }
    }
}
