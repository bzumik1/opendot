mod copies;
mod simple_common;

use copies::{Change, Kind, RAW_PEB, copy, position};
use opendot_flasher::core::bytes::sha;
use simple_common::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

const UBI: &str = "root/dev/mtd7";
const WAITING: &[u8] = b"boot-recovery\0";
const COMMAND: usize = 32;
const SLOTS: usize = 0x360;

fn missed_at(phase: Phase, times: usize) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(phase);
    bench.world().miss = (1..=times).collect();
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_BL2");
    for _ in 1..times {
        assert_eq!(stopped(&engine), ("E_BL2".into(), ProblemKind::Plug));
        assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_BL2");
    }
    let state = bench.journal();
    assert_eq!(state.phase, Phase::Cycle2);
    assert!(state.nand_start && state.acceptance.is_some());
    (bench, engine)
}

fn missed() -> (Bench, Arc<SimpleEngine>) {
    missed_at(Phase::Cycle2, 1)
}

fn files_below(folder: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(at) = open.pop() {
        for entry in fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                let name = path.strip_prefix(folder).unwrap().display().to_string();
                found.insert(name, sha(&fs::read(&path).unwrap()));
            }
        }
    }
    found
}

fn first_backup(bench: &Bench) -> [BTreeMap<String, String>; 2] {
    ["dump-1", "factory"].map(|name| files_below(&bench.session.join(name)))
}

fn kept(before: &Journal, now: &Journal) {
    assert_eq!(now.dump, before.dump);
    assert_eq!(now.dump_sum, before.dump_sum);
    assert_eq!(now.volumes, before.volumes);
    assert_eq!(now.second, before.second);
    assert_eq!(now.acceptance, before.acceptance);
}

fn goes_on_with_the_first_backup(bench: &Bench, engine: &SimpleEngine) {
    let before = bench.journal();
    let files = first_backup(bench);
    bench.run_until(engine, Phase::Provision);
    let now = bench.journal();
    kept(&before, &now);
    assert!(!now.nand_start && now.written);
    assert_eq!(first_backup(bench), files);
    assert!(bench.session.join("dump-2/backup/manifest.json").is_file());
    assert!(!bench.session.join("dump-3").exists());
}

fn change_flash(bench: &Bench, change: impl FnOnce(&mut Vec<u8>)) {
    let path = bench.base.join(UBI);
    let mut flash = fs::read(&path).unwrap();
    change(&mut flash);
    fs::write(&path, flash).unwrap();
}

fn id(bench: &Bench, name: &str) -> u32 {
    let volumes = &bench.plan.volumes;
    volumes
        .iter()
        .find(|volume| volume.name == name)
        .unwrap()
        .id
}

fn move_block(flash: &mut [u8], id: u32) {
    let from = position(flash, id);
    let to = flash
        .chunks(RAW_PEB)
        .rposition(|block| block.iter().all(|byte| *byte == 0xff))
        .unwrap();
    let block = flash[from * RAW_PEB..(from + 1) * RAW_PEB].to_vec();
    flash[to * RAW_PEB..(to + 1) * RAW_PEB].copy_from_slice(&block);
    flash[from * RAW_PEB..(from + 1) * RAW_PEB].fill(0xff);
}

fn nothing_touched(bench: &Bench, before: &str) {
    bench.nothing_written();
    let sent = bench.sent();
    assert!(!sent[before.len()..].contains("flash attach"));
}

fn stops(bench: &Bench, engine: &SimpleEngine, checks: &[&str]) {
    let before = bench.journal();
    let files = first_backup(bench);
    let sent = bench.sent();
    assert_eq!(code(go(engine, Go::Unplugged { sure: false })), "E_DEVICE");
    assert_eq!(stopped(engine), ("E_DEVICE".into(), ProblemKind::Help));
    assert_eq!(view(engine).problem.unwrap().checks, checks);
    let now = bench.journal();
    kept(&before, &now);
    assert!(now.nand_start);
    assert_eq!(first_backup(bench), files);
    nothing_touched(bench, &sent);
}

fn becomes_the_backup(bench: &Bench, engine: &SimpleEngine) {
    let first = bench.journal();
    let files = files_below(&bench.session.join("dump-1"));
    let sent = bench.sent();
    go(engine, Go::Unplugged { sure: false }).unwrap();
    assert_eq!(view(engine).screen, Screen::Second);
    let now = bench.journal();
    assert_eq!(now.dump, 2);
    assert_eq!(now.unit, first.unit);
    assert_eq!(now.second.state, SecondState::None);
    assert!(now.acceptance.is_none() && now.accepting.is_none() && !now.nand_start);
    let manifest = fs::read(bench.session.join("dump-2/backup/manifest.json")).unwrap();
    assert_eq!(now.dump_sum, Some(sha(&manifest)));
    assert_eq!(files_below(&bench.session.join("dump-1")), files);
    for name in VOLUMES {
        let saved = fs::read(bench.session.join(format!("factory/{name}.bin"))).unwrap();
        assert!(saved == bench.volume(name), "{name} differs");
    }
    assert!(!bench.session.join("dump-3").exists());
    nothing_touched(bench, &sent);
}

fn misc_with(bench: &Bench, command: &[u8]) -> Vec<u8> {
    let mut misc = bench.factory("misc");
    misc[..COMMAND].fill(0);
    misc[..command.len()].copy_from_slice(command);
    misc[SLOTS + 5..SLOTS + 7].copy_from_slice(&[0xff, 0xfe]);
    misc
}

#[test]
fn a_missed_window_after_the_acceptance_keeps_the_backup() {
    let (bench, engine) = missed_at(Phase::Accept, 1);
    goes_on_with_the_first_backup(&bench, &engine);
    assert_eq!(bench.sent().matches("flash rollback factory").count(), 1);
    assert_eq!(bench.world().bl2_calls, 2);
}

#[test]
fn three_missed_windows_in_a_row_keep_the_backup() {
    let (bench, engine) = missed_at(Phase::Accept, 3);
    goes_on_with_the_first_backup(&bench, &engine);
    assert_eq!(bench.sent().matches("flash rollback factory").count(), 1);
    assert_eq!(bench.world().bl2_calls, 4);
}

#[test]
fn a_normal_start_may_change_userdata_and_move_blocks() {
    let (bench, engine) = missed();
    bench.change_volume("userdata", b"used by the original software");
    change_flash(&bench, |flash| {
        for name in ["idme_nand", "misc", "boot_a"] {
            move_block(flash, id(&bench, name));
        }
    });
    goes_on_with_the_first_backup(&bench, &engine);
    assert!(!bench.session.join("later-1").exists());
}

#[test]
fn a_power_cut_while_the_echo_is_read_again_is_read_from_the_start() {
    let (bench, engine) = missed();
    let files = first_backup(&bench);
    bench.world().cuts = vec![(" nand 7 ", Cut::Power)];
    assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_LINK");
    let state = bench.journal();
    assert_eq!(state.dump, 1);
    assert!(state.nand_start && state.acceptance.is_some());
    assert_eq!(first_backup(&bench), files);
    let half = bench.session.join("dump-2/backup/manifest.json");
    let half: serde_json::Value = serde_json::from_slice(&fs::read(half).unwrap()).unwrap();
    assert_eq!(half["complete"], false);
    goes_on_with_the_first_backup(&bench, &engine);
    let whole = bench.session.join("dump-2/backup/manifest.json");
    let whole: serde_json::Value = serde_json::from_slice(&fs::read(whole).unwrap()).unwrap();
    let parts = whole["parts"].as_array().unwrap();
    assert!(parts.iter().all(|part| part["boot"] == parts[0]["boot"]));
}

#[test]
fn a_changed_saved_volume_makes_the_new_reading_the_backup() {
    let (bench, engine) = missed_at(Phase::Accept, 1);
    bench.change_volume("cache", b"used by the original software");
    let first = bench.journal().acceptance;
    becomes_the_backup(&bench, &engine);
    assert_eq!(bench.world().bl2_calls, 2);
    bench.run_until(&engine, Phase::Provision);
    let now = bench.journal();
    assert_eq!(now.dump, 2);
    assert!(now.acceptance.is_some() && now.acceptance != first);
    assert_eq!(bench.sent().matches("flash rollback factory").count(), 2);
    assert_eq!(bench.world().bl2_calls, 3);
}

#[test]
fn a_changed_persist_makes_the_new_reading_the_backup() {
    let (bench, engine) = missed();
    bench.change_volume("persist", b"used by the original software");
    becomes_the_backup(&bench, &engine);
}

#[test]
fn a_changed_slot_record_with_the_same_choice_makes_the_new_reading_the_backup() {
    let (bench, engine) = missed();
    bench.change_volume("misc", &misc_with(&bench, b""));
    becomes_the_backup(&bench, &engine);
}

#[test]
fn a_waiting_command_in_misc_stops() {
    let (bench, engine) = missed();
    bench.change_volume("misc", &misc_with(&bench, WAITING));
    stops(&bench, &engine, &["misc"]);
}

fn a_changed_partition_stops(index: usize, name: &str) {
    let (bench, engine) = missed();
    let path = bench.base.join(format!("root/dev/mtd{index}"));
    let mut data = fs::read(&path).unwrap();
    data[100] ^= 1;
    fs::write(&path, data).unwrap();
    stops(&bench, &engine, &[name]);
}

#[test]
fn a_changed_first_reserve_stops() {
    a_changed_partition_stops(1, "reserve_0");
}

#[test]
fn a_changed_last_reserve_stops() {
    a_changed_partition_stops(5, "reserve_2");
}

#[test]
fn a_damaged_tee_after_a_missed_window_stops() {
    let (bench, engine) = missed();
    bench.change_volume("tee1", &[0; 64]);
    stops(
        &bench,
        &engine,
        &["tee-equal", "tee-version", "rollback-tee1"],
    );
}

#[test]
fn another_echo_after_a_missed_window_stops() {
    let (bench, engine) = missed();
    let before = bench.journal();
    let mut identity = bench.factory("idme_nand");
    let at = identity
        .windows(12)
        .position(|window| window == b"020000000001")
        .unwrap();
    identity[at + 11] = b'2';
    bench.change_volume("idme_nand", &identity);
    let sent = bench.sent();
    assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_DEVICE");
    assert_eq!(stopped(&engine), ("E_DEVICE".into(), ProblemKind::Help));
    let now = bench.journal();
    kept(&before, &now);
    assert_eq!(now.unit, before.unit);
    assert!(now.nand_start);
    nothing_touched(&bench, &sent);
}

#[test]
fn an_uncertain_block_in_the_new_reading_stops_and_is_read_again() {
    let (bench, engine) = missed();
    let before = bench.journal();
    let boot = id(&bench, "boot_a");
    change_flash(&bench, |flash| {
        copy(flash, boot, Kind::DamagedHeader, Change::LastByte)
    });
    let sent = bench.sent();
    assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_BACKUP");
    assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Retry));
    assert_eq!(view(&engine).problem.unwrap().checks, ["boot_a"]);
    let now = bench.journal();
    kept(&before, &now);
    assert!(now.nand_start);
    nothing_touched(&bench, &sent);
    drop(engine);
    bench.started_normally();
    let engine = bench.engine();
    assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Retry));
    goes_on_with_the_first_backup(&bench, &engine);
}

fn userdata_of_another_system(name: &str) {
    let (bench, engine) = missed();
    let held = bench.base.join("userdata").join(name);
    if name.ends_with(".tar") {
        fs::write(&held, [0; 1024]).unwrap();
    } else {
        fs::create_dir(&held).unwrap();
    }
    assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_DEVICE");
    assert_eq!(view(&engine).problem.unwrap().checks, ["userdata"]);
    let sent = bench.sent();
    for word in ["flash write", "flash access /", "flash provision"] {
        assert!(!sent.contains(word), "{word} was sent");
    }
    assert!(!bench.journal().written);
}

#[test]
fn a_folder_of_opendot_after_a_missed_window_stops_before_the_first_write() {
    userdata_of_another_system("opendot");
}

#[test]
fn a_kept_archive_after_a_missed_window_stops_before_the_first_write() {
    userdata_of_another_system("opendot.before.tar");
}

#[test]
fn a_folder_of_techo5_after_a_missed_window_stops_before_the_first_write() {
    userdata_of_another_system("techo5-linux");
}

fn session_of_an_earlier_version(phase: Phase) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(phase);
    bench.edit_journal(|state| {
        state.written = false;
        state.nand_start = true;
    });
    let engine = bench.engine();
    (bench, engine)
}

fn verified_before_the_first_write(bench: &Bench) {
    let sent = bench.sent();
    let attached = sent.find("flash attach").unwrap();
    let written = sent.find("flash access /").unwrap();
    let checked = sent[attached..written].matches("flash verify").count();
    assert!(checked >= VOLUMES.len(), "{checked}");
}

#[test]
fn an_earlier_session_before_the_first_attach_goes_on() {
    let (bench, engine) = session_of_an_earlier_version(Phase::Open);
    goes_on_with_the_first_backup(&bench, &engine);
    verified_before_the_first_write(&bench);
}

#[test]
fn an_earlier_session_right_before_the_first_write_goes_on() {
    let (bench, engine) = session_of_an_earlier_version(Phase::Access);
    goes_on_with_the_first_backup(&bench, &engine);
    verified_before_the_first_write(&bench);
}

#[test]
fn a_program_that_ends_after_the_comparison_still_verifies_before_the_first_write() {
    let (bench, engine) = session_of_an_earlier_version(Phase::Access);
    bench.run_until(&engine, Phase::VerifyFactory);
    drop(engine);
    goes_on_with_the_first_backup(&bench, &bench.engine());
    verified_before_the_first_write(&bench);
}

#[test]
fn a_damaged_first_backup_is_not_compared() {
    let (bench, engine) = missed();
    fs::write(bench.session.join("dump-1/backup/mtd7/0001"), b"damaged").unwrap();
    let sent = bench.sent();
    assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_BACKUP");
    let now = bench.journal();
    assert_eq!((now.phase, now.dump), (Phase::Read, 2));
    assert!(now.acceptance.is_none());
    nothing_touched(&bench, &sent);
}
