mod copies;
mod simple_common;

use copies::{Change, Kind, RAW_PEB, copy, position, renumber};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::store::Store;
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
    stops_after(bench, engine, Go::Unplugged { sure: false }, checks);
}

fn stops_after(bench: &Bench, engine: &SimpleEngine, next: Go, checks: &[&str]) {
    let before = bench.journal();
    let files = first_backup(bench);
    let sent = bench.sent();
    assert_eq!(code(go(engine, next)), "E_DEVICE");
    assert_eq!(stopped(engine), ("E_DEVICE".into(), ProblemKind::Help));
    assert_eq!(view(engine).problem.unwrap().checks, checks);
    let now = bench.journal();
    kept(&before, &now);
    assert!(now.nand_start);
    assert_eq!(first_backup(bench), files);
    nothing_touched(bench, &sent);
}

fn becomes_the_backup(bench: &Bench, engine: &SimpleEngine) {
    becomes_the_backup_after(bench, engine, Go::Unplugged { sure: false });
}

fn becomes_the_backup_after(bench: &Bench, engine: &SimpleEngine, next: Go) {
    let first = bench.journal();
    let files = files_below(&bench.session.join("dump-1"));
    let sent = bench.sent();
    go(engine, next).unwrap();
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

fn change_partition(bench: &Bench, index: usize) {
    let path = bench.base.join(format!("root/dev/mtd{index}"));
    let mut data = fs::read(&path).unwrap();
    data[100] ^= 1;
    fs::write(&path, data).unwrap();
}

fn a_changed_partition_stops(index: usize, name: &str) {
    let (bench, engine) = missed();
    change_partition(&bench, index);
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
fn another_image_number_of_the_whole_flash_stops() {
    let (bench, engine) = missed();
    change_flash(&bench, |flash| renumber(flash, true));
    stops(&bench, &engine, &["flash"]);
}

#[test]
fn another_image_number_of_some_blocks_is_an_uncertain_reading() {
    let (bench, engine) = missed();
    let before = bench.journal();
    change_flash(&bench, |flash| renumber(flash, false));
    let sent = bench.sent();
    assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_BACKUP");
    assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Retry));
    assert_eq!(view(&engine).problem.unwrap().checks, ["flash"]);
    kept(&before, &bench.journal());
    nothing_touched(&bench, &sent);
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

fn parts(bench: &Bench) -> usize {
    let manifest = fs::read(bench.session.join("dump-1/backup/manifest.json")).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    manifest["parts"].as_array().unwrap().len()
}

fn one_reading(bench: &Bench) -> usize {
    2 * parts(bench)
}

fn cut_right_after_the_comparison(cut: Cut) -> (Bench, Arc<SimpleEngine>) {
    let (bench, engine) = missed();
    let before = bench.journal();
    let reading = one_reading(&bench);
    bench.world().cut_after_reads = Some((reading, cut));
    assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_LINK");
    assert!(bench.world().cut_after_reads.is_none());
    assert_eq!(bench.world().reads, reading);
    let now = bench.journal();
    kept(&before, &now);
    assert_eq!(now.phase, Phase::Cycle2);
    (bench, engine)
}

#[test]
fn a_power_cut_right_after_the_comparison_does_not_hide_a_changed_reserve() {
    let (bench, engine) = cut_right_after_the_comparison(Cut::Power);
    change_partition(&bench, 1);
    stops_after(&bench, &engine, Go::Retry, &["reserve_0"]);
}

#[test]
fn a_power_cut_right_after_the_comparison_does_not_hide_a_changed_persist() {
    let (bench, engine) = cut_right_after_the_comparison(Cut::Power);
    bench.change_volume("persist", b"used by the original software");
    becomes_the_backup_after(&bench, &engine, Go::Retry);
}

#[test]
fn a_program_that_ends_right_after_the_comparison_compares_again() {
    let (bench, engine) = cut_right_after_the_comparison(Cut::Power);
    drop(engine);
    change_partition(&bench, 1);
    let engine = bench.engine();
    stops_after(&bench, &engine, Go::Retry, &["reserve_0"]);
}

#[test]
fn a_lost_cable_right_after_the_comparison_needs_no_second_reading() {
    let (bench, engine) = cut_right_after_the_comparison(Cut::Dead);
    goes_on_with_the_first_backup(&bench, &engine);
    assert_eq!(bench.world().reads, one_reading(&bench));
}

fn cut_after_the_second_start() -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(Phase::Cycle2);
    let world = bench.echo.world.clone();
    let mut setup = bench.setup();
    let inner = setup.observer.take().unwrap();
    setup.observer = Some(Arc::new(move |store: &Store, phase| {
        let saved = fs::read(store.root().join(journal::NAME)).unwrap();
        let state = journal::parse(&saved).unwrap();
        let mut world = world.lock().unwrap();
        let first = !world.cut_done.contains(&" hello");
        if phase == Phase::Cycle2 && state.cold_starts.len() == 2 && first {
            world.cuts = vec![(" hello", Cut::Power)];
        }
        drop(world);
        inner(store, phase);
    }));
    let engine = Arc::new(SimpleEngine::open(setup).unwrap());
    *bench.clock.person.lock().unwrap() = Arc::downgrade(&engine);
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    let state = bench.journal();
    assert_eq!((state.phase, state.cold_starts.len()), (Phase::Cycle2, 2));
    (bench, engine)
}

#[test]
fn a_power_cut_after_the_second_start_is_compared_too() {
    let (bench, engine) = cut_after_the_second_start();
    change_partition(&bench, 1);
    assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
    assert_eq!(view(&engine).problem.unwrap().checks, ["reserve_0"]);
    assert_eq!(bench.journal().dump, 1);
    bench.nothing_written();
    assert!(!bench.sent().contains("flash attach"));
}

#[test]
fn a_missed_window_costs_one_reading_of_the_flash() {
    let (bench, engine) = missed();
    assert_eq!(bench.world().reads, 0);
    goes_on_with_the_first_backup(&bench, &engine);
    assert_eq!(bench.world().reads, one_reading(&bench));
}

#[test]
fn a_changed_flash_is_not_read_a_third_time() {
    let (bench, engine) = missed();
    bench.change_volume("cache", b"used by the original software");
    becomes_the_backup(&bench, &engine);
    assert_eq!(bench.world().reads, one_reading(&bench));
    bench.run_until(&engine, Phase::Provision);
    assert_eq!(bench.world().reads, one_reading(&bench) + 2);
}

#[test]
fn the_check_before_the_first_write_leaves_unfinished_settings_alone() {
    for name in ["techo5-linux.new", "opendot.before.tar.new"] {
        let (bench, engine) = missed();
        let held = bench.base.join("userdata").join(name);
        let file = if name.ends_with(".tar.new") {
            held.clone()
        } else {
            fs::create_dir(&held).unwrap();
            held.join("left")
        };
        fs::write(&file, b"left by another program").unwrap();
        assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_DEVICE");
        assert_eq!(view(&engine).problem.unwrap().checks, ["userdata"]);
        assert_eq!(fs::read(&file).unwrap(), b"left by another program");
        assert!(!bench.sent().contains("flash access undo"), "{name}");
        assert!(!bench.sent().contains("flash access /"), "{name}");
        assert!(!bench.journal().written);
    }
}

#[test]
fn a_newer_persist_block_with_a_damaged_header_is_not_the_same() {
    let (bench, engine) = missed();
    let before = bench.journal();
    let persist = id(&bench, "persist");
    change_flash(&bench, |flash| {
        copy(flash, persist, Kind::DamagedHeader, Change::LastByte)
    });
    let sent = bench.sent();
    assert_eq!(code(go(&engine, Go::Unplugged { sure: false })), "E_BACKUP");
    assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Retry));
    assert_eq!(view(&engine).problem.unwrap().checks, ["persist"]);
    let now = bench.journal();
    kept(&before, &now);
    assert!(now.nand_start);
    nothing_touched(&bench, &sent);
}

fn missed_from_the_start(prepare: impl FnOnce(&Bench)) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::new();
    prepare(&bench);
    let engine = bench.engine();
    to_form(&engine);
    let calls = bench.world().bl2_calls;
    bench.world().miss = vec![calls + 1];
    assert_eq!(code(install_form(&engine)), "E_BL2");
    let state = bench.journal();
    assert_eq!((state.phase, state.dump), (Phase::Cycle2, 1));
    assert!(state.nand_start && state.acceptance.is_some());
    (bench, engine)
}

#[test]
fn a_doubtful_persist_in_the_first_backup_is_never_the_same() {
    let (bench, engine) = missed_from_the_start(|bench| {
        let persist = id(bench, "persist");
        change_flash(bench, |flash| {
            copy(flash, persist, Kind::DamagedHeader, Change::LastByte)
        });
    });
    becomes_the_backup_after(&bench, &engine, Go::Unplugged { sure: false });
}

#[test]
fn a_command_that_waited_in_the_first_backup_already_stops() {
    let (bench, engine) = missed_from_the_start(|bench| {
        bench.change_volume("misc", &misc_with(bench, WAITING));
    });
    stops(&bench, &engine, &["misc"]);
}

#[test]
fn a_waiting_command_stops_beside_an_allowed_change() {
    let (bench, engine) = missed();
    bench.change_volume("cache", b"used by the original software");
    bench.change_volume("misc", &misc_with(&bench, WAITING));
    stops(&bench, &engine, &["misc"]);
}

#[test]
fn a_changed_reserve_stops_beside_allowed_changes() {
    let (bench, engine) = missed();
    bench.change_volume("cache", b"used by the original software");
    bench.change_volume("persist", b"used by the original software");
    bench.change_volume("userdata", b"used by the original software");
    change_partition(&bench, 1);
    change_partition(&bench, 5);
    stops(&bench, &engine, &["reserve_0", "reserve_2"]);
}

#[test]
fn several_allowed_changes_together_make_one_new_backup() {
    let (bench, engine) = missed();
    bench.change_volume("cache", b"used by the original software");
    bench.change_volume("persist", b"used by the original software");
    bench.change_volume("misc", &misc_with(&bench, b""));
    bench.change_volume("userdata", b"used by the original software");
    change_flash(&bench, |flash| move_block(flash, id(&bench, "boot_a")));
    becomes_the_backup(&bench, &engine);
}

const EXTRACTED: [&str; 2] = ["factory/system_a.bin", "factory/SHA256SUMS"];

#[test]
fn a_damaged_extracted_file_does_not_hide_a_changed_reserve() {
    for file in EXTRACTED {
        let (bench, engine) = missed();
        let before = bench.journal();
        fs::write(bench.session.join(file), b"damaged").unwrap();
        change_partition(&bench, 1);
        let sent = bench.sent();
        for next in [Go::Unplugged { sure: false }, Go::Retry] {
            let _ = go(&engine, next);
        }
        assert_eq!(stopped(&engine), ("E_DEVICE".into(), ProblemKind::Help));
        assert_eq!(view(&engine).problem.unwrap().checks, ["reserve_0"]);
        let now = bench.journal();
        kept(&before, &now);
        assert!(now.nand_start);
        nothing_touched(&bench, &sent);
    }
}

#[test]
fn a_damaged_extracted_file_is_taken_from_the_first_backup_again() {
    for file in EXTRACTED {
        let (bench, engine) = missed();
        let before = bench.journal();
        let files = first_backup(&bench);
        fs::write(bench.session.join(file), b"damaged").unwrap();
        bench.run_until(&engine, Phase::Provision);
        kept(&before, &bench.journal());
        assert_eq!(first_backup(&bench), files, "{file}");
        assert_eq!(bench.world().reads, one_reading(&bench));
    }
}

fn a_damaged_first_backup_stops(phase: Phase) {
    let (bench, engine) = if phase == Phase::Cycle2 {
        missed()
    } else {
        let bench = Bench::at(phase);
        let engine = bench.engine();
        (bench, engine)
    };
    let before = bench.journal();
    let part = bench.session.join("dump-1/backup/mtd7/0001");
    let good = fs::read(&part).unwrap();
    fs::write(&part, b"damaged").unwrap();
    let sent = bench.sent();
    for _ in 0..2 {
        let result = follow(&engine);
        assert_eq!(code(result), "E_BACKUP");
        assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Retry));
        let now = bench.journal();
        kept(&before, &now);
        assert_eq!(now.phase, phase);
        assert_eq!(now.nand_start, before.nand_start);
    }
    nothing_touched(&bench, &sent);
    assert_eq!(bench.world().reads, 0);
    fs::write(&part, good).unwrap();
    bench.run_until(&engine, Phase::Provision);
    kept(&before, &bench.journal());
}

#[test]
fn a_damaged_first_backup_stops_the_comparison_until_it_is_whole() {
    a_damaged_first_backup_stops(Phase::Cycle2);
}

#[test]
fn a_damaged_first_backup_after_the_acceptance_is_not_replaced() {
    a_damaged_first_backup_stops(Phase::Open);
}

fn written_by_the_earlier_program(name: &str, phase: Phase) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(phase);
    let kept = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/earlier_sessions")
        .join(name);
    let read = |path: &Path| -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    };
    let record = bench.session.join(journal::NAME);
    let fresh = read(&record);
    let mut state = read(&kept.join(journal::NAME));
    assert!(state.get("unit_locked").is_none());
    assert_eq!(state["nand_start"], true);
    for made in ["release", "files", "mac"] {
        state[made] = fresh[made].clone();
    }
    fs::write(record, serde_json::to_vec(&state).unwrap()).unwrap();
    let manifest = fs::read(kept.join("manifest.json")).unwrap();
    fs::write(bench.session.join("dump-1/backup/manifest.json"), manifest).unwrap();
    assert_eq!(bench.journal().phase, phase);
    bench.world().running = None;
    let engine = bench.engine();
    (bench, engine)
}

const EARLIER: [(&str, Phase); 2] = [("cycle2", Phase::Cycle2), ("open", Phase::Open)];

#[test]
fn a_missed_session_of_the_earlier_program_goes_on_without_a_change() {
    for (name, phase) in EARLIER {
        let (bench, engine) = written_by_the_earlier_program(name, phase);
        goes_on_with_the_first_backup(&bench, &engine);
        assert_eq!(bench.world().reads, one_reading(&bench), "{name}");
        verified_before_the_first_write(&bench);
    }
}

#[test]
fn a_missed_session_of_the_earlier_program_takes_a_changed_persist_as_new_backup() {
    for (name, phase) in EARLIER {
        let (bench, engine) = written_by_the_earlier_program(name, phase);
        bench.change_volume("persist", b"used by the original software");
        becomes_the_backup_after(&bench, &engine, Go::Retry);
    }
}

#[test]
fn a_missed_session_of_the_earlier_program_stops_at_a_changed_reserve() {
    for (name, phase) in EARLIER {
        let (bench, engine) = written_by_the_earlier_program(name, phase);
        change_partition(&bench, 1);
        stops_after(&bench, &engine, Go::Retry, &["reserve_0"]);
    }
}

fn unseen(prepare: impl FnOnce(&mut World)) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(Phase::Cycle2);
    prepare(&mut bench.world());
    let engine = bench.engine();
    (bench, engine)
}

const UNSEEN: [fn(&mut World); 3] = [
    |world| world.returns = vec![1],
    |world| world.failed = vec![1],
    |world| world.blind = true,
];

#[test]
fn a_start_that_passed_in_the_same_cycle_does_not_hide_a_changed_reserve() {
    for prepare in UNSEEN {
        let (bench, engine) = unseen(prepare);
        change_partition(&bench, 1);
        stops_after(&bench, &engine, Go::Retry, &["reserve_0"]);
        assert_eq!(bench.world().bl2_calls, 1);
    }
}

#[test]
fn a_start_that_passed_in_the_same_cycle_costs_one_reading() {
    for prepare in UNSEEN {
        let (bench, engine) = unseen(prepare);
        goes_on_with_the_first_backup(&bench, &engine);
        assert_eq!(bench.world().reads, one_reading(&bench));
        assert_eq!(bench.world().bl2_calls, 1);
    }
}

#[test]
fn a_power_cut_out_of_sight_is_read_too() {
    let bench = Bench::at(Phase::Cycle3);
    bench.world().stays = true;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_POWER");
    let before = bench.journal();
    assert!(!before.nand_start && before.later == 0);
    bench.started_normally();
    bench.world().stays = false;
    bench.kill(Phase::VerifyAgain);
    let _ = go(&engine, Go::Unplugged { sure: false });
    assert_eq!(bench.journal().later, 1, "{:?}", view(&engine));
}

#[test]
fn a_run_without_a_fault_never_reads_the_flash_again() {
    let bench = Bench::new();
    let engine = bench.engine();
    to_form(&engine);
    let calls = bench.world().bl2_calls;
    install_form(&engine).unwrap();
    assert_eq!(view(&engine).screen, Screen::Done);
    assert_eq!(bench.world().bl2_calls, calls + 3);
    let now = bench.journal();
    assert_eq!((now.dump, now.later), (1, 0));
    for name in ["dump-2", "later-1"] {
        assert!(!bench.session.join(name).exists(), "{name}");
    }
}

fn is_read_after_the_first_write(phase: Phase, prepare: fn(&mut World)) {
    let bench = Bench::at(phase);
    prepare(&mut bench.world());
    let engine = bench.engine();
    bench.kill(Phase::VerifyAgain);
    let _ = go(&engine, Go::Retry);
    let now = bench.journal();
    assert_eq!(now.later, 1, "{:?}", view(&engine));
    assert!(!now.nand_start);
}

#[test]
fn a_start_that_passed_after_the_first_write_is_read_too() {
    for prepare in UNSEEN {
        is_read_after_the_first_write(Phase::Cycle3, prepare);
    }
}

#[test]
fn a_start_that_passed_at_the_dry_run_is_read_too() {
    is_read_after_the_first_write(Phase::RamUboot, |world| world.failed = vec![1]);
}
