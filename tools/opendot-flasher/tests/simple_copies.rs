mod copies;
mod simple_common;

use copies::{
    Change, Kind, RAW_PEB, TABLE, begun, copy, discarded, interrupted, position, readdress,
    stale_table, unname,
};
use opendot_flasher::core::backup::{ecc_offsets, part_path, read_manifest, ubi_source};
use opendot_flasher::core::bytes::{be32, sha};
use opendot_flasher::core::identify::contested;
use opendot_flasher::core::simple::journal::NAME;
use opendot_flasher::core::store::Store;
use opendot_flasher::core::ubi::scan_ubi;
use simple_common::*;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy)]
enum Plant {
    Copy(&'static str, Kind, Change),
    DamagedOnly(&'static str),
    Unnamed(&'static str),
    Begun(&'static str),
    Discarded(&'static str),
    Interrupted(&'static str, bool),
    Unreadable(&'static str),
    Readdressed(&'static str),
    StaleTable,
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
    let page = bench.plan.limits.page;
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
                    Plant::Unnamed(name) => unname(&mut flash, id(name)),
                    Plant::Begun(name) => begun(&mut flash, id(name)),
                    Plant::Discarded(name) => discarded(&mut flash, id(name)),
                    Plant::Interrupted(name, counted) => {
                        let at = interrupted(&mut flash, id(name), counted) * peb;
                        let last = at + peb - page;
                        fs::write(&faults, format!("{{\"ecc\":[[7,{at}],[7,{last}]]}}")).unwrap();
                    }
                    Plant::Unreadable(name) => {
                        let at = position(&flash, id(name)) * peb;
                        fs::write(&faults, format!("{{\"ecc\":[[7,{at}]]}}")).unwrap();
                    }
                    Plant::Readdressed(name) => readdress(&mut flash, id(name)),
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

fn plant_again(bench: &Bench, name: &str) {
    let id = bench
        .plan
        .volumes
        .iter()
        .find(|volume| volume.name == name)
        .unwrap()
        .id;
    let path = bench.base.join("root/dev/mtd7");
    let mut flash = fs::read(&path).unwrap();
    copy(&mut flash, id, Kind::DamagedHeader, Change::LastByte);
    fs::write(&path, flash).unwrap();
}

fn erased_by_the_echo(bench: &Bench) {
    let faults = bench.base.join("faults.json");
    let list: serde_json::Value = serde_json::from_slice(&fs::read(&faults).unwrap()).unwrap();
    let at = list["ecc"][0][1].as_u64().unwrap() as usize / plan_peb(bench) * RAW_PEB;
    let path = bench.base.join("root/dev/mtd7");
    let mut flash = fs::read(&path).unwrap();
    flash[at..at + RAW_PEB].fill(0xff);
    fs::write(&path, flash).unwrap();
    fs::write(&faults, "{}").unwrap();
}

fn waits_for_a_new_backup(bench: &Bench, engine: &SimpleEngine, check: &str) {
    stopped_before_the_save(bench, engine, ProblemKind::Retry, &[check]);
}

fn stopped_before_the_save(
    bench: &Bench,
    engine: &SimpleEngine,
    kind: ProblemKind,
    checks: &[&str],
) {
    let stop = ("E_BACKUP".to_owned(), kind);
    assert_eq!(stopped(engine), stop);
    let now = view(engine);
    assert_eq!(now.problem.unwrap().checks, checks);
    assert!(now.untouched);
    let state = bench.journal();
    assert_eq!(state.phase, Phase::Read);
    assert!(state.dump >= 2);
    assert!(!state.attached && state.factory_list.is_none() && state.volumes.is_empty());
    assert!(!bench.session.join("factory").exists());
    assert!(!bench.sent().contains("flash attach"));
    bench.untouched();
}

fn saved_from_a_new_dump(bench: &Bench, engine: &SimpleEngine) {
    assert_eq!(view(engine).screen, Screen::Second);
    let state = bench.journal();
    assert!(state.dump >= 2);
    let manifest = |dump: u32| {
        sha(&fs::read(
            bench
                .session
                .join(format!("dump-{dump}/backup/manifest.json")),
        )
        .unwrap())
    };
    assert_eq!(state.dump_sum, Some(manifest(state.dump)));
    for name in VOLUMES {
        let saved = fs::read(bench.session.join(format!("factory/{name}.bin"))).unwrap();
        assert!(saved == bench.factory(name), "{name} differs");
    }
}

fn refused(plants: &'static [Plant], check: &str) -> Bench {
    let (bench, engine, result) = read_with(plants);
    assert_eq!(code(result), "E_BACKUP");
    waits_for_a_new_backup(&bench, &engine, check);
    assert_eq!(bench.journal().dump, 2);
    drop(engine);
    waits_for_a_new_backup(&bench, &bench.engine(), check);
    bench
}

fn refused_for_good(plants: &'static [Plant], checks: &[&str]) -> Bench {
    let (bench, engine, result) = read_with(plants);
    assert_eq!(code(result), "E_BACKUP");
    stopped_before_the_save(&bench, &engine, ProblemKind::Help, checks);
    drop(engine);
    bench.started_normally();
    let engine = bench.engine();
    stopped_before_the_save(&bench, &engine, ProblemKind::Help, checks);
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    assert_eq!(bench.journal().dump, 2);
    bench
}

fn contested_in_first_dump(bench: &Bench, saved: &[&str]) -> Vec<String> {
    let store = Store::open_session(&bench.session.join("dump-1")).unwrap();
    let manifest = read_manifest(&store).unwrap().unwrap();
    let source = ubi_source(&bench.plan, &store, &manifest).unwrap();
    let ecc = ecc_offsets(&bench.plan, &manifest);
    let map = scan_ubi(&bench.plan, &source, &ecc).unwrap();
    contested(&bench.plan, &source, &ecc, &map, saved).unwrap()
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
    assert_eq!(contested_in_first_dump(&bench, &[]), ["uboot_a"]);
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
fn a_saved_part_without_its_volume_header_is_not_saved_as_empty() {
    refused_for_good(&[Plant::Unnamed("boot_a")], &["unnamed-data"]);
}

#[test]
fn data_without_a_volume_header_is_told_together_with_a_doubled_identity() {
    refused_for_good(
        &[
            Plant::Unnamed("boot_a"),
            Plant::Copy("idme_nand", Kind::DamagedHeader, Change::Nothing),
        ],
        &["unnamed-data", "idme_nand"],
    );
}

#[test]
fn an_older_part_is_not_saved_for_a_newer_one_without_its_volume_header() {
    refused_for_good(
        &[
            Plant::Unnamed("boot_a"),
            Plant::Copy("boot_a", Kind::Stale, Change::LastByte),
        ],
        &["unnamed-data"],
    );
}

#[test]
fn a_saved_part_with_an_unreadable_first_page_is_not_saved_as_empty() {
    refused(
        &[
            Plant::Unreadable("boot_a"),
            Plant::DamagedOnly("boot_a"),
            Plant::Unnamed("boot_a"),
        ],
        "unread-block",
    );
}

#[test]
fn a_block_whose_erasing_was_interrupted_leads_to_a_normal_start_and_a_new_backup() {
    const COUNTED: &[Plant] = &[Plant::Interrupted("boot_a", true)];
    const DAMAGED: &[Plant] = &[Plant::Interrupted("boot_a", false)];
    for plants in [COUNTED, DAMAGED] {
        let (bench, engine, result) = read_with(plants);
        assert_eq!(code(result), "E_BACKUP");
        waits_for_a_new_backup(&bench, &engine, "unread-block");
        assert_eq!(code(go(&engine, Go::Retry)), "E_BACKUP");
        waits_for_a_new_backup(&bench, &engine, "unread-block");
        erased_by_the_echo(&bench);
        bench.started_normally();
        go(&engine, Go::Retry).unwrap();
        saved_from_a_new_dump(&bench, &engine);
    }
}

#[test]
fn data_without_a_volume_header_outweighs_an_interrupted_erasing() {
    refused_for_good(
        &[
            Plant::Interrupted("boot_a", true),
            Plant::Unnamed("system_a"),
        ],
        &["unnamed-data", "unread-block"],
    );
}

#[test]
fn an_identity_without_its_volume_header_is_not_kept_for_the_echo() {
    const ALONE: &[Plant] = &[Plant::Unnamed("idme_nand")];
    const OLDER: &[Plant] = &[
        Plant::Unnamed("idme_nand"),
        Plant::Copy("idme_nand", Kind::Stale, Change::Nothing),
    ];
    for plants in [ALONE, OLDER] {
        let bench = refused_for_good(plants, &["unnamed-data"]);
        assert!(bench.journal().unit.is_none());
    }
}

#[test]
fn blocks_that_the_echo_erases_by_itself_do_not_stop_the_backup() {
    let (bench, engine, result) =
        read_with(&[Plant::Begun("boot_a"), Plant::Discarded("system_a")]);
    result.unwrap();
    assert_eq!(view(&engine).screen, Screen::Second);
    assert_eq!(bench.journal().dump, 1);
    for name in VOLUMES {
        let saved = fs::read(bench.session.join(format!("factory/{name}.bin"))).unwrap();
        assert!(saved == bench.factory(name), "{name} differs");
    }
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

#[test]
fn a_doubled_identity_is_never_taken_as_the_identity_of_the_echo() {
    let orders: [&'static [Plant]; 2] = [
        &[
            Plant::Copy("idme_nand", Kind::DamagedTwin, Change::Nothing),
            Plant::Readdressed("idme_nand"),
        ],
        &[Plant::Copy("idme_nand", Kind::DamagedTwin, Change::Address)],
    ];
    for plants in orders {
        let (bench, engine, result) = read_with(plants);
        assert_eq!(code(result), "E_BACKUP");
        waits_for_a_new_backup(&bench, &engine, "idme_nand");
        assert_eq!(bench.journal().unit, None);
        bench.started_normally();
        go(&engine, Go::Retry).unwrap();
        saved_from_a_new_dump(&bench, &engine);
        assert_eq!(bench.journal().unit, Some(sha(&bench.factory("idme_nand"))));
    }
}

#[test]
fn an_identity_kept_by_an_earlier_version_from_a_doubled_block_is_dropped() {
    let (bench, engine, result) =
        read_with(&[Plant::Copy("idme_nand", Kind::DamagedTwin, Change::Address)]);
    assert_eq!(code(result), "E_BACKUP");
    drop(engine);
    bench.edit_journal(|state| state.unit = Some("0".repeat(64)));
    bench.started_normally();
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    saved_from_a_new_dump(&bench, &engine);
}

fn double_in_the_dump(bench: &Bench, name: &str, change: Change) {
    let id = bench
        .plan
        .volumes
        .iter()
        .find(|volume| volume.name == name)
        .unwrap()
        .id;
    let folder = bench.session.join(format!("dump-{}", bench.journal().dump));
    let list = folder.join("backup/manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&list).unwrap()).unwrap();
    let ubi = bench.plan.device.ubi_mtd as u64;
    let parts: Vec<&mut serde_json::Value> = manifest["parts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|part| part["mtd"].as_u64() == Some(ubi))
        .collect();
    let paths: Vec<PathBuf> = parts
        .iter()
        .map(|part| {
            folder.join(part_path(
                ubi as u32,
                part["index"].as_u64().unwrap() as u32,
            ))
        })
        .collect();
    let pieces: Vec<Vec<u8>> = paths.iter().map(|path| fs::read(path).unwrap()).collect();
    let mut flash = pieces.concat();
    copy(&mut flash, id, Kind::DamagedTwin, change);
    let mut at = 0;
    for ((part, path), piece) in parts.into_iter().zip(paths).zip(pieces) {
        let data = &flash[at..at + piece.len()];
        fs::write(path, data).unwrap();
        part["sha256"] = sha(data).into();
        at += piece.len();
    }
    let data = serde_json::to_vec(&manifest).unwrap();
    fs::write(&list, &data).unwrap();
    bench.edit_journal(|state| state.dump_sum = Some(sha(&data)));
}

fn saved_by_an_earlier_version(form: bool, name: &str, change: Change) -> Bench {
    let bench = Bench::new();
    let engine = bench.engine();
    if form {
        to_form(&engine);
    } else {
        to_backup(&engine);
        go(&engine, Go::Backup).unwrap();
    }
    drop(engine);
    double_in_the_dump(&bench, name, change);
    bench.edit_journal(|state| state.unit_locked = false);
    bench
}

fn is_read_again(bench: &Bench, engine: &SimpleEngine, dump: u32) {
    let state = bench.journal();
    assert_eq!((state.phase, state.dump), (Phase::Read, dump + 1));
    assert!(state.acceptance.is_none() && !state.written);
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
    bench.started_normally();
    go(engine, Go::Retry).unwrap();
    saved_from_a_new_dump(bench, engine);
}

const TWIN_BOOT: Plant = Plant::Copy("boot_a", Kind::Twin, Change::LastByte);
const NEWER_ID: Plant = Plant::Copy("idme_nand", Kind::DamagedHeader, Change::Address);

fn old_flash_stop(plants: &'static [Plant], save: bool, wrong: bool) -> Bench {
    let (bench, engine, result) = read_with(plants);
    assert_eq!(code(result), "E_BACKUP");
    drop(engine);
    let identity = if wrong {
        changed_identity(&bench)
    } else {
        bench.factory("idme_nand")
    };
    bench.edit_journal(|state| {
        state.unit = Some(sha(&identity));
        state.unit_locked = false;
        let problem = state.problem.as_mut().unwrap();
        problem.checks = vec!["flash".into()];
        if save {
            problem.kind = ProblemKind::Help;
            state.phase = Phase::Save;
            state.dump = 1;
        }
    });
    bench
}

#[test]
fn an_old_flash_stop_rechecks_both_sound_identity_copies() {
    for save in [false, true] {
        let bench = old_flash_stop(
            &[
                Plant::Copy("idme_nand", Kind::Twin, Change::Nothing),
                Plant::Readdressed("idme_nand"),
            ],
            save,
            true,
        );
        bench.started_normally();
        let engine = bench.engine();
        go(&engine, Go::Retry).unwrap();
        saved_from_a_new_dump(&bench, &engine);
        assert_eq!(bench.journal().unit, Some(sha(&bench.factory("idme_nand"))));
    }
}

#[test]
fn an_old_flash_stop_keeps_a_clear_identity_when_boot_is_doubled() {
    for save in [false, true] {
        let bench = old_flash_stop(&[TWIN_BOOT], save, false);
        bench.change_volume("idme_nand", &changed_identity(&bench));
        bench.started_normally();
        let engine = bench.engine();
        assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
        assert_eq!(bench.journal().unit, Some(sha(&bench.factory("idme_nand"))));
        assert!(!bench.sent().contains("flash attach"));
        bench.nothing_written();
    }
}

#[test]
fn a_doubled_boot_cannot_hide_a_newer_identity_with_a_bad_erase_header() {
    for plants in [&[TWIN_BOOT, NEWER_ID], &[NEWER_ID, TWIN_BOOT]] {
        let (bench, engine, result) = read_with(plants);
        assert_eq!(code(result), "E_BACKUP");
        assert_eq!(bench.journal().unit, None);
        waits_for_a_new_backup(&bench, &engine, "idme_nand");
        bench.started_normally();
        go(&engine, Go::Retry).unwrap();
        saved_from_a_new_dump(&bench, &engine);
    }
}

#[test]
fn an_old_flash_stop_rechecks_the_identity_even_when_boot_is_also_doubled() {
    let bench = old_flash_stop(&[TWIN_BOOT, NEWER_ID], false, true);
    bench.started_normally();
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    saved_from_a_new_dump(&bench, &engine);
}

#[test]
fn a_doubled_boot_and_a_stale_identity_keep_the_clear_fingerprint() {
    let (bench, engine, result) = read_with(&[
        TWIN_BOOT,
        Plant::Copy("idme_nand", Kind::Stale, Change::Address),
    ]);
    assert_eq!(code(result), "E_BACKUP");
    waits_for_a_new_backup(&bench, &engine, "flash");
    assert_eq!(bench.journal().unit, Some(sha(&bench.factory("idme_nand"))));
    bench.change_volume("idme_nand", &changed_identity(&bench));
    bench.started_normally();
    assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
}

const HIDDEN_ID: &[Plant] = &[
    Plant::Copy("idme_nand", Kind::DamagedTwin, Change::Nothing),
    Plant::Readdressed("idme_nand"),
    Plant::Copy("boot_a", Kind::DamagedHeader, Change::LastByte),
];

fn old_boot_stop(save: bool) -> Bench {
    let bench = old_flash_stop(HIDDEN_ID, save, true);
    bench.edit_journal(|state| {
        state.problem.as_mut().unwrap().checks = vec!["boot_a".into()];
    });
    bench
}

fn resume_clean_backup(bench: &Bench) {
    bench.started_normally();
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    saved_from_a_new_dump(bench, &engine);
    assert_eq!(bench.journal().unit, Some(sha(&bench.factory("idme_nand"))));
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
}

#[test]
fn old_history_finds_a_disputed_identity_when_only_boot_was_reported() {
    for save in [false, true] {
        let bench = old_boot_stop(save);
        resume_clean_backup(&bench);
    }
}

#[test]
fn legacy_retry_without_a_recorded_rejection_keeps_the_binding() {
    let bench = old_boot_stop(false);
    bench.edit_journal(|state| state.problem = None);
    assert_eq!(bench.journal().phase, Phase::Read);
    assert_eq!(bench.journal().dump, 2);
    assert!(bench.journal().unit.is_some());
    bench.started_normally();
    refuse_replacement(&bench);
}

#[test]
fn legacy_retry_cannot_release_a_binding_from_an_unexplained_identify() {
    let bench = old_boot_stop(false);
    let clean = Bench::at(Phase::Second);
    common::copy_tree(&clean.session.join("dump-1"), &bench.session.join("dump-2"));
    bench.edit_journal(|state| {
        state.problem = None;
        state.phase = Phase::Identify;
    });
    refuse_replacement(&bench);
    assert_eq!(bench.journal().dump, 2);
}

#[test]
fn legacy_retry_resolves_a_proven_dispute_before_creating_the_next_folder() {
    let bench = old_boot_stop(false);
    assert!(!bench.session.join("dump-2").exists());
    drop(bench.engine());
    bench.edit_journal(|state| state.problem = None);
    fs::create_dir(bench.session.join("dump-2")).unwrap();
    resume_clean_backup(&bench);
}

#[test]
fn legacy_retry_keeps_a_clear_identity_when_only_boot_was_rejected() {
    let bench = old_flash_stop(&[TWIN_BOOT], false, false);
    bench.edit_journal(|state| {
        state.problem.as_mut().unwrap().checks = vec!["boot_a".into()];
    });
    drop(bench.engine());
    bench.change_volume("idme_nand", &changed_identity(&bench));
    bench.started_normally();
    refuse_replacement(&bench);
}

#[test]
fn old_history_that_cannot_be_checked_keeps_the_binding() {
    for missing in [false, true] {
        let bench = old_boot_stop(false);
        let dump = bench.session.join("dump-1");
        if missing {
            fs::rename(&dump, bench.root.join("missing")).unwrap();
        } else {
            fs::write(dump.join("backup/manifest.json"), b"broken").unwrap();
        }
        bench.edit_journal(|state| {
            state.problem.as_mut().unwrap().checks = vec!["idme_nand".into()];
        });
        let unit = bench.journal().unit;
        bench.started_normally();
        let engine = bench.engine();
        assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
        assert_eq!(bench.journal().unit, unit);
        assert!(!bench.sent().contains("flash attach"));
        bench.nothing_written();
    }
}

#[test]
fn old_history_with_a_clear_identity_refuses_another_echo_after_a_crash() {
    let bench = old_flash_stop(&[TWIN_BOOT], false, false);
    bench.edit_journal(|state| state.problem = None);
    let unit = bench.journal().unit;
    bench.change_volume("idme_nand", &changed_identity(&bench));
    bench.started_normally();
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
    assert_eq!(bench.journal().unit, unit);
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
}

#[test]
fn an_old_form_cannot_turn_an_uncertain_second_copy_into_a_recovery_session() {
    let bench = Bench::at(Phase::Second);
    let engine = bench.engine();
    go(
        &engine,
        Go::Second {
            disk: "stick".into(),
        },
    )
    .unwrap();
    drop(engine);
    let state = bench.journal();
    assert_eq!(state.phase, Phase::Form);
    assert_eq!(state.second.state, SecondState::Done);
    let folder = PathBuf::from(state.second.folder.unwrap());
    double_in_the_dump(&bench, "boot_a", Change::LastByte);
    common::copy_tree(&bench.session.join(format!("dump-{}", state.dump)), &folder);
    let engine = bench.engine();
    assert_eq!(code(install_form(&engine)), "E_BACKUP");
    assert!(!folder.join(NAME).exists());
    assert!(!folder.join("unit").exists());
    assert!(!bench.session.join("unit").exists());
    assert!(!view(&engine).can_restore);
    is_read_again(&bench, &engine, state.dump);
}

#[test]
fn an_interrupted_save_drops_an_ambiguous_identity_before_retry_in_place() {
    let (bench, engine, result) = read_with(&[
        Plant::Copy("idme_nand", Kind::DamagedTwin, Change::Nothing),
        Plant::Readdressed("idme_nand"),
    ]);
    assert_eq!(code(result), "E_BACKUP");
    drop(engine);
    let wrong = changed_identity(&bench);
    bench.edit_journal(|state| {
        state.phase = Phase::Save;
        state.dump = 1;
        state.problem = None;
        state.unit = Some(sha(&wrong));
    });
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_BACKUP");
    waits_for_a_new_backup(&bench, &engine, "idme_nand");
    assert_eq!(bench.journal().unit, None);
    bench.started_normally();
    go(&engine, Go::Retry).unwrap();
    saved_from_a_new_dump(&bench, &engine);
    assert_eq!(bench.journal().unit, Some(sha(&bench.factory("idme_nand"))));
}

#[test]
fn an_ambiguous_retry_keeps_the_identity_from_an_earlier_clear_dump() {
    let (bench, engine, result) = read_with(NEWER_BOOT);
    assert_eq!(code(result), "E_BACKUP");
    let unit = Some(sha(&bench.factory("idme_nand")));
    assert_eq!(bench.journal().unit, unit);
    bench.started_normally();
    plant_again(&bench, "idme_nand");
    assert_eq!(code(go(&engine, Go::Retry)), "E_BACKUP");
    waits_for_a_new_backup(&bench, &engine, "idme_nand");
    assert_eq!(bench.journal().unit, unit);
    drop(engine);
    let engine = bench.engine();
    assert_eq!(bench.journal().unit, unit);
    bench.change_volume("idme_nand", &changed_identity(&bench));
    bench.started_normally();
    assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
}

#[test]
fn a_backup_saved_by_an_earlier_version_is_judged_before_the_second_copy() {
    let bench = saved_by_an_earlier_version(false, "boot_a", Change::LastByte);
    let dump = bench.journal().dump;
    let engine = bench.engine();
    assert_eq!(view(&engine).screen, Screen::Second);
    let copied = go(
        &engine,
        Go::Second {
            disk: "stick".into(),
        },
    );
    assert_eq!(code(copied), "E_BACKUP");
    is_read_again(&bench, &engine, dump);
}

#[test]
fn a_backup_saved_by_an_earlier_version_is_judged_before_the_attach() {
    let bench = saved_by_an_earlier_version(true, "boot_a", Change::LastByte);
    let dump = bench.journal().dump;
    let engine = bench.engine();
    assert_eq!(view(&engine).screen, Screen::Install);
    assert_eq!(code(install_form(&engine)), "E_BACKUP");
    is_read_again(&bench, &engine, dump);
}

#[test]
fn an_accepted_backup_of_an_earlier_version_that_is_uncertain_today_is_made_again() {
    for (phase, missed) in [(Phase::Cycle2, true), (Phase::Open, false)] {
        let bench = Bench::at(phase);
        double_in_the_dump(&bench, "boot_a", Change::LastByte);
        bench.edit_journal(|state| {
            state.unit_locked = false;
            state.written = false;
            state.nand_start = missed;
        });
        let old = bench.session.join("dump-1");
        let copy = bench.root.join("old-dump");
        common::copy_tree(&old, &copy);
        assert!(bench.journal().acceptance.is_some());
        let engine = bench.engine();
        assert_eq!(code(go(&engine, Go::Retry)), "E_BACKUP", "{phase:?}");
        assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Retry));
        assert_eq!(view(&engine).problem.unwrap().checks, ["boot_a"]);
        is_read_again(&bench, &engine, 1);
        let same = Command::new("diff").arg("-r").args([&old, &copy]).status();
        assert!(same.unwrap().success());
    }
}

#[test]
fn a_wrong_identity_saved_by_an_earlier_version_is_dropped_with_its_backup() {
    let bench = saved_by_an_earlier_version(true, "idme_nand", Change::Address);
    bench.edit_journal(|state| state.unit = Some("0".repeat(64)));
    let dump = bench.journal().dump;
    let engine = bench.engine();
    assert_eq!(code(install_form(&engine)), "E_BACKUP");
    is_read_again(&bench, &engine, dump);
}

fn replaced_dump(phase: Phase) -> Bench {
    let other = refused(
        &[Plant::Copy(
            "idme_nand",
            Kind::DamagedHeader,
            Change::Address,
        )],
        "idme_nand",
    );
    let bench = Bench::at(phase);
    bench.edit_journal(|state| {
        state.unit_locked = false;
        state.nand_start = phase == Phase::Accept;
        if phase == Phase::Read {
            state.dump = 2;
            state.problem = other.journal().problem;
        }
    });
    let original = bench.journal();
    assert_eq!(original.unit, Some(sha(&bench.factory("idme_nand"))));
    let dump = bench.session.join("dump-1");
    fs::rename(&dump, bench.root.join("original")).unwrap();
    fs::rename(other.session.join("dump-1"), &dump).unwrap();
    let manifest = fs::read(dump.join("backup/manifest.json")).unwrap();
    assert_ne!(original.dump_sum, Some(sha(&manifest)));
    assert_eq!(bench.journal(), original);
    bench
}

fn refuse_after_replacement(bench: &Bench) {
    let state = bench.journal();
    assert_eq!((state.phase, state.dump), (Phase::Read, 2));
    bench.change_volume("idme_nand", &changed_identity(bench));
    bench.started_normally();
    assert_eq!(code(go(&bench.engine(), Go::Retry)), "E_DEVICE");
    assert_eq!(bench.journal().unit, Some(sha(&bench.factory("idme_nand"))));
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
}

#[test]
fn replaced_dump_cannot_release_the_binding_on_form_submission() {
    let bench = replaced_dump(Phase::Form);
    assert_eq!(code(install_form(&bench.engine())), "E_BACKUP");
    assert!(!bench.session.join("unit").exists());
    refuse_after_replacement(&bench);
}

#[test]
fn replaced_dump_allows_a_fresh_backup_of_the_original_echo() {
    let bench = replaced_dump(Phase::Form);
    assert_eq!(code(install_form(&bench.engine())), "E_BACKUP");
    resume_clean_backup(&bench);
}

#[test]
fn replaced_dump_cannot_release_the_binding_after_a_start_and_a_crash() {
    let bench = replaced_dump(Phase::Accept);
    let engine = bench.engine();
    bench.kill(Phase::Read);
    let _ = go(&engine, Go::Retry);
    drop(engine);
    refuse_after_replacement(&bench);
}

#[test]
fn replaced_dump_cannot_release_the_binding_from_a_legacy_retry() {
    let bench = replaced_dump(Phase::Read);
    refuse_after_replacement(&bench);
}

fn failed_second_verification() -> Bench {
    let (bench, engine, result) = read_with(&[
        Plant::Copy("idme_nand", Kind::DamagedTwin, Change::Nothing),
        Plant::Readdressed("idme_nand"),
    ]);
    assert_eq!(code(result), "E_BACKUP");
    waits_for_a_new_backup(&bench, &engine, "idme_nand");
    assert_eq!(bench.journal().unit, None);
    let original = bench.factory("idme_nand");
    bench.change_volume("idme_nand", &original);
    bench.kill(Phase::Save);
    let _ = go(&engine, Go::Retry);
    drop(engine);
    let saved = bench.journal();
    assert_eq!((saved.phase, saved.dump), (Phase::Save, 2));
    assert_eq!(saved.unit, Some(sha(&original)));
    damage_dump(&bench);
    assert_eq!(code(go(&bench.engine(), Go::Retry)), "E_BACKUP");
    let retry = bench.journal();
    assert_eq!((retry.phase, retry.dump), (Phase::Read, 2));
    assert_eq!(retry.unit, saved.unit);
    bench
}

fn refuse_replacement(bench: &Bench) {
    let unit = bench.journal().unit;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
    assert_eq!(bench.journal().unit, unit);
    assert!(!bench.session.join("factory").exists());
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
}

#[test]
fn verified_dump_keeps_the_binding_after_damage_and_a_restart() {
    let bench = failed_second_verification();
    bench.change_volume("idme_nand", &changed_identity(&bench));
    bench.started_normally();
    refuse_replacement(&bench);
    assert!(bench.journal().dump > 2);
}

#[test]
fn verified_dump_allows_the_original_echo_after_damage_and_a_restart() {
    let bench = failed_second_verification();
    resume_clean_backup(&bench);
    assert!(bench.journal().dump > 2);
}

#[test]
fn verified_dump_keeps_the_binding_when_the_failed_dump_disappears() {
    let bench = failed_second_verification();
    fs::rename(bench.session.join("dump-2"), bench.root.join("lost")).unwrap();
    bench.change_volume("idme_nand", &changed_identity(&bench));
    refuse_replacement(&bench);
    assert_eq!(bench.journal().dump, 2);
}

fn legacy_failed_verification() -> Bench {
    let bench = failed_second_verification();
    let path = bench.session.join(NAME);
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("unit_locked");
    fs::write(path, serde_json::to_vec(&old).unwrap()).unwrap();
    bench
}

#[test]
fn verified_dump_keeps_the_binding_in_an_older_read_journal() {
    let bench = legacy_failed_verification();
    bench.change_volume("idme_nand", &changed_identity(&bench));
    bench.started_normally();
    refuse_replacement(&bench);
}

#[test]
fn legacy_retry_refuses_another_echo_after_losing_the_whole_dump() {
    let bench = legacy_failed_verification();
    fs::rename(bench.session.join("dump-2"), bench.root.join("lost")).unwrap();
    bench.change_volume("idme_nand", &changed_identity(&bench));
    bench.started_normally();
    refuse_replacement(&bench);
}

#[test]
fn legacy_retry_allows_the_original_echo_after_losing_the_whole_dump() {
    let bench = legacy_failed_verification();
    fs::rename(bench.session.join("dump-2"), bench.root.join("lost")).unwrap();
    resume_clean_backup(&bench);
}

#[test]
fn legacy_retry_keeps_the_binding_with_an_unexplained_empty_folder() {
    let bench = legacy_failed_verification();
    let dump = bench.session.join("dump-2");
    fs::rename(&dump, bench.root.join("lost")).unwrap();
    fs::create_dir(dump).unwrap();
    bench.change_volume("idme_nand", &changed_identity(&bench));
    bench.started_normally();
    refuse_replacement(&bench);
}

fn damage_dump(bench: &Bench) -> (PathBuf, Vec<u8>) {
    let id = bench
        .plan
        .volumes
        .iter()
        .find(|volume| volume.name == "boot_a")
        .unwrap()
        .id;
    let dump = bench.journal().dump;
    fs::read_dir(bench.session.join(format!("dump-{dump}/backup/mtd7")))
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
    let bench = refused(&[Plant::Unreadable("boot_a")], "flash");
    let store = Store::open_session(&bench.session.join("dump-1")).unwrap();
    let manifest = read_manifest(&store).unwrap().unwrap();
    let source = ubi_source(&bench.plan, &store, &manifest).unwrap();
    let ecc = ecc_offsets(&bench.plan, &manifest);
    assert_eq!(code(scan_ubi(&bench.plan, &source, &ecc)), "E_UNEXPECTED");
}

#[test]
fn two_blocks_with_the_same_number_end_in_the_same_stop() {
    refused(
        &[Plant::Copy("boot_a", Kind::Twin, Change::Nothing)],
        "flash",
    );
}

#[test]
fn two_copies_with_the_same_number_stop_in_either_order() {
    refused(
        &[Plant::Copy("boot_a", Kind::DamagedTwin, Change::LastByte)],
        "boot_a",
    );
    refused(
        &[
            Plant::Copy("boot_a", Kind::Twin, Change::LastByte),
            Plant::DamagedOnly("boot_a"),
        ],
        "boot_a",
    );
}

const NEWER_BOOT: &[Plant] = &[Plant::Copy("boot_a", Kind::DamagedHeader, Change::LastByte)];

#[test]
fn trying_again_after_a_normal_start_asks_for_the_power_and_reads_the_echo_again() {
    let (bench, engine, result) = read_with(NEWER_BOOT);
    assert_eq!(code(result), "E_BACKUP");
    let cycles = bench.world().bl2_calls;
    bench.started_normally();
    bench.clock.plugs.lock().unwrap().clear();
    bench.clock.whys.lock().unwrap().clear();
    go(&engine, Go::Retry).unwrap();
    let plugs = bench.clock.plugs.lock().unwrap().clone();
    assert!(plugs.contains(&PlugPhase::Unplug));
    let whys = bench.clock.whys.lock().unwrap().clone();
    assert!(!whys.is_empty());
    assert!(whys.iter().all(|why| *why == PlugWhy::Connect), "{whys:?}");
    assert_eq!(bench.world().bl2_calls, cycles + 1);
    saved_from_a_new_dump(&bench, &engine);
    assert_eq!(contested_in_first_dump(&bench, &VOLUMES), ["boot_a"]);
}

#[test]
fn a_second_reading_that_is_not_sound_stops_the_same_way() {
    let (bench, engine, result) = read_with(NEWER_BOOT);
    assert_eq!(code(result), "E_BACKUP");
    bench.clock.plugs.lock().unwrap().clear();
    assert_eq!(code(go(&engine, Go::Retry)), "E_BACKUP");
    waits_for_a_new_backup(&bench, &engine, "boot_a");
    assert_eq!(bench.journal().dump, 3);
    assert!(bench.clock.plugs.lock().unwrap().is_empty());
    bench.started_normally();
    plant_again(&bench, "boot_a");
    let cycles = bench.world().bl2_calls;
    assert_eq!(code(go(&engine, Go::Retry)), "E_BACKUP");
    waits_for_a_new_backup(&bench, &engine, "boot_a");
    assert_eq!(bench.world().bl2_calls, cycles + 1);
    assert!(bench.journal().dump > 3);
}

#[test]
fn a_program_started_again_at_the_stop_reads_the_echo_again() {
    let (bench, engine, result) = read_with(NEWER_BOOT);
    assert_eq!(code(result), "E_BACKUP");
    drop(engine);
    bench.started_normally();
    let engine = bench.engine();
    waits_for_a_new_backup(&bench, &engine, "boot_a");
    go(&engine, Go::Retry).unwrap();
    saved_from_a_new_dump(&bench, &engine);
}

#[test]
fn a_stop_saved_by_an_earlier_version_can_be_tried_again() {
    let (bench, engine, result) = read_with(NEWER_BOOT);
    assert_eq!(code(result), "E_BACKUP");
    drop(engine);
    let mut state = bench.journal();
    state.phase = Phase::Save;
    state.dump = 1;
    state.problem.as_mut().unwrap().kind = ProblemKind::Help;
    fs::write(
        bench.session.join(NAME),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
    bench.started_normally();
    let engine = bench.engine();
    waits_for_a_new_backup(&bench, &engine, "boot_a");
    go(&engine, Go::Retry).unwrap();
    saved_from_a_new_dump(&bench, &engine);
}

#[test]
fn a_later_stop_is_not_hidden_by_the_earlier_one() {
    let (bench, engine, result) = read_with(NEWER_BOOT);
    assert_eq!(code(result), "E_BACKUP");
    let blocked = bench.session.join("dump-2");
    fs::write(&blocked, "").unwrap();
    assert_eq!(code(go(&engine, Go::Retry)), "E_SESSION");
    assert_eq!(
        stopped(&engine),
        ("E_SESSION".to_owned(), ProblemKind::Retry)
    );
    assert!(view(&engine).problem.unwrap().checks.is_empty());
    fs::remove_file(&blocked).unwrap();
    bench.started_normally();
    go(&engine, Go::Retry).unwrap();
    saved_from_a_new_dump(&bench, &engine);
}

fn changed_identity(bench: &Bench) -> Vec<u8> {
    let mut identity = bench.factory("idme_nand");
    let at = identity
        .windows(12)
        .position(|window| window == b"020000000001")
        .unwrap();
    identity[at + 11] = b'2';
    identity
}

#[test]
fn another_echo_is_still_refused_after_the_stop() {
    let (bench, engine, result) = read_with(NEWER_BOOT);
    assert_eq!(code(result), "E_BACKUP");
    let unit = bench.journal().unit;
    let identity = changed_identity(&bench);
    bench.change_volume("idme_nand", &identity);
    bench.started_normally();
    assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
    assert_eq!(bench.journal().unit, unit);
    assert!(!bench.session.join("factory").exists());
}

#[test]
fn a_backup_that_cannot_be_read_from_the_disk_keeps_its_own_code() {
    let bench = Bench::new();
    let part = bench.session.join("dump-1/backup/mtd7/0000");
    let mut setup = bench.setup();
    let inner = setup.observer.take().unwrap();
    setup.observer = Some(Arc::new(move |store: &Store, phase| {
        if phase == Phase::Save {
            let _ = fs::remove_file(&part);
        }
        inner(store, phase);
    }));
    let engine = Arc::new(SimpleEngine::open(setup).unwrap());
    *bench.clock.person.lock().unwrap() = Arc::downgrade(&engine);
    to_backup(&engine);
    assert_eq!(code(go(&engine, Go::Backup)), "E_FILE");
    assert!(view(&engine).problem.unwrap().checks.is_empty());
    let state = bench.journal();
    assert_eq!((state.phase, state.dump), (Phase::Save, 1));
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
