mod simple_common;

use opendot_flasher::core::backup::{ecc_offsets, read_manifest, ubi_source};
use opendot_flasher::core::bytes::{be32, crc_raw};
use opendot_flasher::core::identify::contested;
use opendot_flasher::core::store::Store;
use opendot_flasher::core::ubi::scan_ubi;
use simple_common::*;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const PAGE: usize = 4096;
const RAW_PAGE: usize = PAGE + 256;
const RAW_PEB: usize = 64 * RAW_PAGE;
const LEB: usize = 63 * PAGE;
const TABLE: u32 = 0x7fff_efff;
const RECORD: usize = 172;
const NEWER: u64 = 1_000_000;
const OLDER: u64 = 1;

#[derive(Clone, Copy)]
enum Kind {
    DamagedHeader,
    Stale,
    Moved,
    Torn,
}

#[derive(Clone, Copy)]
enum Change {
    Nothing,
    LastByte,
    Address,
}

#[derive(Clone, Copy)]
enum Plant {
    Copy(&'static str, Kind, Change),
    DamagedOnly(&'static str),
    Unreadable(&'static str),
    StaleTable,
}

fn data_of(block: &[u8]) -> Vec<u8> {
    block
        .chunks(RAW_PAGE)
        .flat_map(|page| &page[..PAGE])
        .copied()
        .collect()
}

fn position(flash: &[u8], id: u32) -> usize {
    flash
        .chunks(RAW_PEB)
        .position(|block| {
            block[2048..2052] == *b"UBI!" && be32(block, 2056) == id && be32(block, 2060) == 0
        })
        .unwrap()
}

fn copy(flash: &mut [u8], id: u32, kind: Kind, change: Change) {
    let source = flash
        .chunks(RAW_PEB)
        .nth(position(flash, id))
        .unwrap()
        .to_vec();
    let free = flash
        .chunks(RAW_PEB)
        .position(|block| block.iter().all(|byte| *byte == 0xff))
        .unwrap();
    let mut data = data_of(&source);
    let start = data.len() - LEB;
    match change {
        Change::Nothing => {}
        Change::LastByte => data[start + LEB - 1] ^= 0xff,
        Change::Address => {
            let at = data
                .windows(12)
                .position(|window| window == b"020000000001")
                .unwrap();
            data[at + 11] = b'2';
        }
    }
    let sqnum = if matches!(kind, Kind::Stale) {
        OLDER
    } else {
        NEWER
    };
    data[2088..2096].copy_from_slice(&sqnum.to_be_bytes());
    if matches!(kind, Kind::Moved | Kind::Torn) {
        let torn = u32::from(matches!(kind, Kind::Torn));
        let sum = crc_raw(&data[start..]) ^ torn;
        data[2054] = 1;
        data[2068..2072].copy_from_slice(&(LEB as u32).to_be_bytes());
        data[2080..2084].copy_from_slice(&sum.to_be_bytes());
    }
    let sum = crc_raw(&data[2048..2108]);
    data[2108..2112].copy_from_slice(&sum.to_be_bytes());
    if matches!(kind, Kind::DamagedHeader) {
        data[60] ^= 1;
    }
    let block = &mut flash[free * RAW_PEB..(free + 1) * RAW_PEB];
    block.copy_from_slice(&source);
    for (page, chunk) in data.chunks(PAGE).enumerate() {
        block[page * RAW_PAGE..page * RAW_PAGE + PAGE].copy_from_slice(chunk);
    }
}

fn stale_table(flash: &mut [u8]) {
    let at = position(flash, TABLE);
    copy(flash, TABLE, Kind::DamagedHeader, Change::Nothing);
    let data = &mut flash[at * RAW_PEB + RAW_PAGE..at * RAW_PEB + RAW_PAGE + PAGE];
    let record = data
        .chunks_mut(RECORD)
        .find(|record| be32(record, 0) != 0)
        .unwrap();
    record[13] = 1;
    let sum = crc_raw(&record[..RECORD - 4]);
    record[RECORD - 4..].copy_from_slice(&sum.to_be_bytes());
}

fn read_with(plants: &'static [Plant]) -> (Bench, Arc<SimpleEngine>, Outcome<Option<String>>) {
    let bench = Bench::new();
    let plan = bench.plan.clone();
    let id = move |name: &str| {
        plan.volumes
            .iter()
            .find(|volume| volume.name == name)
            .map_or(TABLE, |volume| volume.id)
    };
    let path = bench.base.join("root/dev/mtd7");
    let faults = bench.base.join("faults.json");
    let peb = plan_peb(&bench);
    let done = AtomicBool::new(false);
    let mut setup = bench.setup();
    let inner = setup.observer.take().unwrap();
    setup.observer = Some(Arc::new(move |store: &Store, phase| {
        if phase == Phase::Read && !done.swap(true, Ordering::SeqCst) {
            let mut flash = fs::read(&path).unwrap();
            for plant in plants {
                match *plant {
                    Plant::Copy(name, kind, change) => copy(&mut flash, id(name), kind, change),
                    Plant::DamagedOnly(name) => {
                        let at = position(&flash, id(name));
                        flash[at * RAW_PEB + 60] ^= 1;
                    }
                    Plant::Unreadable(name) => {
                        let at = position(&flash, id(name)) * peb;
                        fs::write(&faults, format!("{{\"ecc\":[[7,{at}]]}}")).unwrap();
                    }
                    Plant::StaleTable => stale_table(&mut flash),
                }
            }
            fs::write(&path, flash).unwrap();
        }
        inner(store, phase);
    }));
    let engine = Arc::new(SimpleEngine::open(setup).unwrap());
    *bench.clock.person.lock().unwrap() = Arc::downgrade(&engine);
    to_backup(&engine);
    let result = go(&engine, Go::Backup);
    (bench, engine, result)
}

fn plan_peb(bench: &Bench) -> usize {
    bench.plan.limits.peb
}

fn refused(plants: &'static [Plant], volume: &str) -> Bench {
    let (bench, engine, result) = read_with(plants);
    assert_eq!(code(result), "E_BACKUP");
    let stop = ("E_BACKUP".to_owned(), ProblemKind::Help);
    assert_eq!(stopped(&engine), stop);
    let now = view(&engine);
    assert_eq!(now.problem.unwrap().checks, [volume]);
    assert!(now.untouched);
    let state = bench.journal();
    assert_eq!(state.phase, Phase::Save);
    assert_eq!(state.dump, 1);
    assert!(!state.attached && state.factory_list.is_none() && state.volumes.is_empty());
    assert!(!bench.session.join("factory").exists());
    assert!(!bench.sent().contains("flash attach"));
    bench.untouched();
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    drop(engine);
    assert_eq!(stopped(&bench.engine()), stop);
    bench
}

fn judged_alone(bench: &Bench) -> Vec<String> {
    let store = Store::open_session(&bench.session.join("dump-1")).unwrap();
    let manifest = read_manifest(&store).unwrap().unwrap();
    let source = ubi_source(&bench.plan, &store, &manifest).unwrap();
    let ecc = ecc_offsets(&bench.plan, &manifest);
    let map = scan_ubi(&bench.plan, &source, &ecc).unwrap();
    contested(&bench.plan, &source, &ecc, &map, &[]).unwrap()
}

#[test]
fn two_volume_tables_to_choose_from_stop_before_the_save() {
    refused(
        &[Plant::Copy(
            "volume-table",
            Kind::DamagedHeader,
            Change::Nothing,
        )],
        "volume-table",
    );
}

#[test]
fn two_identities_to_choose_from_stop_before_the_save() {
    refused(
        &[Plant::Copy(
            "idme_nand",
            Kind::DamagedHeader,
            Change::Address,
        )],
        "idme_nand",
    );
}

#[test]
fn two_boot_records_to_choose_from_stop_before_the_save() {
    refused(
        &[Plant::Copy("misc", Kind::DamagedHeader, Change::LastByte)],
        "misc",
    );
}

#[test]
fn a_volume_that_is_only_judged_is_compared() {
    refused(
        &[Plant::Copy("scp_b", Kind::DamagedHeader, Change::Nothing)],
        "scp_b",
    );
}

#[test]
fn two_loaders_to_choose_from_stop_before_the_save() {
    let bench = refused(
        &[Plant::Copy(
            "uboot_a",
            Kind::DamagedHeader,
            Change::LastByte,
        )],
        "uboot_a",
    );
    assert_eq!(judged_alone(&bench), ["uboot_a"]);
}

#[test]
fn a_volume_that_is_only_saved_is_compared() {
    refused(
        &[Plant::Copy("boot_a", Kind::DamagedHeader, Change::LastByte)],
        "boot_a",
    );
}

#[test]
fn a_single_copy_with_a_damaged_header_is_not_saved_as_empty() {
    refused(&[Plant::DamagedOnly("boot_a")], "boot_a");
}

#[test]
fn a_single_identity_with_a_damaged_header_stops_before_the_save() {
    refused(&[Plant::DamagedOnly("idme_nand")], "idme_nand");
}

#[test]
fn an_unreadable_older_copy_ends_in_the_same_stop() {
    refused(
        &[
            Plant::Unreadable("boot_a"),
            Plant::Copy("boot_a", Kind::DamagedHeader, Change::LastByte),
        ],
        "boot_a",
    );
}

#[test]
fn a_stale_volume_table_that_differs_ends_in_the_same_stop() {
    refused(&[Plant::StaleTable], "volume-table");
}

fn damage_dump(bench: &Bench) -> (PathBuf, Vec<u8>) {
    let id = bench
        .plan
        .volumes
        .iter()
        .find(|volume| volume.name == "boot_a")
        .unwrap()
        .id;
    fs::read_dir(bench.session.join("dump-1/backup/mtd7"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find_map(|path| {
            let mut part = fs::read(&path).unwrap();
            let block = part.chunks(RAW_PEB).position(|block| {
                block[2048..2052] == *b"UBI!" && be32(block, 2056) == id && be32(block, 2060) == 0
            })?;
            part[block * RAW_PEB + 60] ^= 1;
            fs::write(&path, &part).unwrap();
            Some((path, part))
        })
        .unwrap()
}

fn read_again(bench: &Bench, engine: &SimpleEngine, damaged: (PathBuf, Vec<u8>)) {
    assert_eq!(code(go(engine, Go::Retry)), "E_BACKUP");
    assert_eq!(stopped(engine), ("E_BACKUP".to_owned(), ProblemKind::Retry));
    assert!(view(engine).problem.unwrap().checks.is_empty());
    go(engine, Go::Retry).unwrap();
    assert_eq!(view(engine).screen, Screen::Second);
    assert!(fs::read(&damaged.0).unwrap() != damaged.1);
    for name in VOLUMES {
        let saved = fs::read(bench.session.join(format!("factory/{name}.bin"))).unwrap();
        assert!(saved == bench.factory(name), "{name} differs");
    }
}

#[test]
fn a_backup_damaged_before_the_save_is_read_again() {
    let bench = Bench::new();
    let engine = bench.engine();
    to_backup(&engine);
    bench.kill(Phase::Save);
    let _ = go(&engine, Go::Backup);
    drop(engine);
    assert_eq!(bench.journal().phase, Phase::Save);
    let damaged = damage_dump(&bench);
    read_again(&bench, &bench.engine(), damaged);
}

#[test]
fn a_save_that_is_tried_again_verifies_the_backup_again() {
    let bench = Bench::new();
    let engine = bench.engine();
    to_backup(&engine);
    let blocked = bench.session.join("factory");
    fs::write(&blocked, "").unwrap();
    go(&engine, Go::Backup).unwrap_err();
    assert_eq!(bench.journal().phase, Phase::Save);
    fs::remove_file(&blocked).unwrap();
    let damaged = damage_dump(&bench);
    read_again(&bench, &engine, damaged);
}

#[test]
fn an_unreadable_block_that_both_scans_choose_is_still_refused() {
    let (bench, _engine, result) = read_with(&[Plant::Unreadable("boot_a")]);
    assert_eq!(code(result), "E_UNEXPECTED");
    assert_eq!(bench.journal().phase, Phase::Save);
    assert!(!bench.session.join("factory").exists());
    let store = Store::open_session(&bench.session.join("dump-1")).unwrap();
    let manifest = read_manifest(&store).unwrap().unwrap();
    let source = ubi_source(&bench.plan, &store, &manifest).unwrap();
    let ecc = ecc_offsets(&bench.plan, &manifest);
    assert_eq!(code(scan_ubi(&bench.plan, &source, &ecc)), "E_UNEXPECTED");
}

#[test]
fn ordinary_leftovers_are_saved_as_the_echo_reads_them() {
    let (bench, engine, result) = read_with(&[
        Plant::Copy("boot_a", Kind::Stale, Change::LastByte),
        Plant::Copy("boot_a", Kind::Torn, Change::LastByte),
        Plant::Copy("uboot_a", Kind::Stale, Change::LastByte),
        Plant::Copy("idme_nand", Kind::Stale, Change::Address),
        Plant::Copy("system_a", Kind::Moved, Change::Nothing),
        Plant::Copy("volume-table", Kind::Stale, Change::Nothing),
        Plant::Copy("persist", Kind::DamagedHeader, Change::LastByte),
    ]);
    result.unwrap();
    assert_eq!(view(&engine).screen, Screen::Second);
    for name in VOLUMES {
        let saved = fs::read(bench.session.join(format!("factory/{name}.bin"))).unwrap();
        assert!(saved == bench.factory(name), "{name} differs");
    }
}
