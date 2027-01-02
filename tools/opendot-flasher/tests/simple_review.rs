mod copies;
mod simple_common;

use copies::{Change, Kind, TABLE, copy, readdress};
use simple_common::common::copy_tree;
use simple_common::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

fn damage(path: &Path, how: &str) {
    match how {
        "deleted" => fs::remove_file(path).unwrap(),
        "truncated" => {
            let data = fs::read(path).unwrap();
            fs::write(path, &data[..data.len() / 2]).unwrap();
        }
        _ => {
            let mut data = fs::read(path).unwrap();
            data[0] ^= 1;
            fs::write(path, data).unwrap();
        }
    }
}

fn part(session: &Path) -> PathBuf {
    let manifest = fs::read(session.join("dump-1/backup/manifest.json")).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    let part = &manifest["parts"][0];
    session.join(format!(
        "dump-1/backup/mtd{}/{:04}",
        part["mtd"].as_u64().unwrap(),
        part["index"].as_u64().unwrap()
    ))
}

fn damaged_backup(phase: Phase, volume: bool, how: &str) {
    let bench = Bench::at(phase);
    let path = if volume {
        bench.session.join("factory/system_a.bin")
    } else {
        part(&bench.session)
    };
    damage(&path, how);
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_BACKUP", "{how}");
    bench.nothing_written_since(phase);
    if phase < Phase::SystemB {
        assert_eq!(stopped(&engine).1, ProblemKind::Retry);
        let journal = bench.journal();
        assert_eq!((journal.phase, journal.dump), (Phase::Read, 2));
    } else {
        assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Help));
        drop(engine);
        let engine = bench.engine();
        assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Help));
    }
}

#[test]
fn a_damaged_dump_before_the_first_write_means_a_new_backup() {
    for how in ["deleted", "truncated", "same size"] {
        damaged_backup(Phase::Accept, false, how);
    }
}

#[test]
fn a_damaged_volume_before_the_first_write_means_a_new_backup() {
    for how in ["deleted", "truncated", "same size"] {
        damaged_backup(Phase::Accept, true, how);
    }
}

#[test]
fn a_damaged_backup_after_a_write_writes_nothing() {
    damaged_backup(Phase::SystemB, false, "same size");
    damaged_backup(Phase::SystemB, true, "truncated");
}

#[test]
fn the_second_copy_is_made_from_sound_files_only() {
    let bench = Bench::at(Phase::Second);
    damage(&bench.session.join("factory/boot_a.bin"), "same size");
    let engine = bench.engine();
    let stick = Go::Second {
        disk: "stick".into(),
    };
    assert_eq!(code(go(&engine, stick)), "E_BACKUP");
    assert_eq!(fs::read_dir(&bench.echo.disk).unwrap().count(), 0);
}

fn copied(bench: &Bench) -> PathBuf {
    let folder = fs::read_dir(&bench.echo.disk)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let new = bench.root.join("new-computer");
    copy_tree(&folder, &new);
    new
}

fn brought_back_from_the_copy(mut bench: Bench) {
    let new = copied(&bench);
    fs::remove_dir_all(&bench.session).unwrap();
    fs::remove_dir_all(&bench.echo.disk).unwrap();
    bench.session = new;
    bench.world().running = None;
    let mut setup = bench.setup();
    setup.floor = bench.root.join("another-data");
    let engine = Arc::new(SimpleEngine::open(setup).unwrap());
    *bench.clock.person.lock().unwrap() = Arc::downgrade(&engine);
    let now = view(&engine);
    assert_eq!(now.screen, Screen::Restore);
    assert!(now.recovery);
    assert!(now.can_restore && !now.restoring && now.result.is_none());
    for other in [Go::Retry, Go::Backup, Go::SecondSkip, Go::Expert] {
        assert_eq!(code(go(&engine, other)), "E_STATE");
    }
    go(&engine, Go::RestoreCancel).unwrap();
    assert_eq!(view(&engine).screen, Screen::Restore);
    go(&engine, Go::Restore { sure: true }).unwrap();
    assert_eq!(view(&engine).screen, Screen::Restored);
    bench.is_factory();
}

fn with_a_second_copy() -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(Phase::Second);
    let engine = bench.engine();
    go(
        &engine,
        Go::Second {
            disk: "stick".into(),
        },
    )
    .unwrap();
    assert_eq!(view(&engine).screen, Screen::Install);
    (bench, engine)
}

#[test]
fn an_old_form_with_a_sound_second_copy_still_enables_recovery() {
    let (bench, engine) = with_a_second_copy();
    drop(engine);
    let engine = bench.engine();
    install_form(&engine).unwrap();
    assert_eq!(view(&engine).screen, Screen::Done);
    drop(engine);
    brought_back_from_the_copy(bench);
}

#[test]
fn the_second_copy_alone_brings_an_installed_echo_back() {
    let (bench, engine) = with_a_second_copy();
    install_form(&engine).unwrap();
    assert_eq!(view(&engine).screen, Screen::Done);
    drop(engine);
    brought_back_from_the_copy(bench);
}

#[test]
fn the_second_copy_alone_brings_back_an_echo_with_a_torn_pair() {
    let (bench, engine) = with_a_second_copy();
    bench.fault(serde_json::json!({"tear": {"volume": "uboot_b"}}));
    assert_eq!(code(install_form(&engine)), "E_LINK");
    assert!(bench.journal().damaged.contains("uboot_b"));
    drop(engine);
    brought_back_from_the_copy(bench);
}

#[test]
fn a_second_disk_that_went_away_before_the_form_is_asked_about() {
    let (bench, engine) = with_a_second_copy();
    assert!(!view(&engine).recovery);
    fs::remove_dir_all(&bench.echo.disk).unwrap();
    asked_again(&bench, &engine);
}

fn asked_again(bench: &Bench, engine: &SimpleEngine) {
    assert_eq!(code(install_form(engine)), "E_COPY");
    let now = view(engine);
    assert_eq!(now.screen, Screen::Second);
    assert_eq!(format!("{:?}", now.copied), "Lost");
    let journal = bench.journal();
    assert!(!journal.attached && journal.second.folder.is_none());
    assert!(!bench.sent().contains("flash "));
}

#[test]
fn a_second_disk_that_went_away_while_the_program_was_closed_is_asked_about() {
    let (bench, engine) = with_a_second_copy();
    drop(engine);
    fs::remove_dir_all(&bench.echo.disk).unwrap();
    let engine = bench.engine();
    let now = view(&engine);
    assert_eq!(now.screen, Screen::Second);
    assert_eq!(format!("{:?}", now.copied), "Lost");
    assert_eq!(code(install_form(&engine)), "E_STATE");
    go(&engine, Go::SecondSkip).unwrap();
    assert!(bench.journal().second.folder.is_none());
}

#[test]
fn a_second_copy_that_is_not_whole_gets_no_recovery_journal() {
    for file in [
        "factory/system_a.bin",
        "dump",
        "release/flasher",
        "release.sig",
    ] {
        for how in ["deleted", "same size"] {
            let (bench, engine) = with_a_second_copy();
            let folder = fs::read_dir(&bench.echo.disk)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let path = if file == "dump" {
                part(&folder)
            } else {
                folder.join(file)
            };
            damage(&path, how);
            asked_again(&bench, &engine);
            assert!(!folder.join(journal::NAME).exists(), "{file} {how}");
        }
    }
}

fn torn_pair_cut_on_the_way_back_at(step: &'static str) {
    let bench = Bench::at(Phase::Pair);
    bench.fault(serde_json::json!({"tear": {"volume": "uboot_b"}}));
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    bench.world().cuts = vec![(step, Cut::Power)];
    let _ = restore(&engine);
    for _ in 0..6 {
        if view(&engine).screen == Screen::Restored {
            break;
        }
        let _ = follow(&engine);
    }
    assert!(bench.world().cuts.is_empty(), "the cut did not happen");
    assert_eq!(
        view(&engine).screen,
        Screen::Restored,
        "{:?}",
        view(&engine)
    );
    bench.is_factory();
}

#[test]
fn a_torn_pair_and_a_cut_at_the_way_back_of_system_b() {
    torn_pair_cut_on_the_way_back_at("flash rollback system_b");
}

#[test]
fn a_torn_pair_and_a_cut_at_the_way_back_of_boot_b() {
    torn_pair_cut_on_the_way_back_at("flash rollback boot_b");
}

#[test]
fn a_torn_pair_and_a_cut_at_the_way_back_of_system_a() {
    torn_pair_cut_on_the_way_back_at("flash rollback system_a");
}

#[test]
fn a_torn_pair_and_a_cut_at_the_way_back_of_boot_a() {
    torn_pair_cut_on_the_way_back_at("flash rollback boot_a");
}

#[test]
fn a_torn_pair_and_a_cut_at_the_way_back_of_the_cache() {
    torn_pair_cut_on_the_way_back_at("flash rollback cache");
}

fn console_that_is_not_the_flasher(open_write: bool) {
    let bench = Bench::at(Phase::SystemB);
    if open_write {
        bench.world().cuts = vec![("flash write system_b", Cut::Power)];
    } else {
        bench.world().running = None;
    }
    let engine = bench.engine();
    if open_write {
        assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    }
    bench.world().console = true;
    assert_eq!(code(go(&engine, Go::Retry)), "E_TOOL");
    assert_eq!(stopped(&engine), ("E_TOOL".into(), ProblemKind::Plug));
    if open_write {
        assert_eq!(
            code(go(&engine, Go::Unplugged { sure: false })),
            "E_CONFIRM"
        );
    }
    bench.kill(Phase::BootB);
    let _ = go(&engine, Go::Unplugged { sure: true });
    assert_eq!(bench.journal().phase, Phase::BootB);
    assert!(bench.session.join("later-1/backup/manifest.json").is_file());
}

#[test]
fn another_console_asks_for_a_power_cycle_and_a_new_dump() {
    console_that_is_not_the_flasher(false);
}

#[test]
fn another_console_during_a_write_asks_to_confirm_the_cut() {
    console_that_is_not_the_flasher(true);
}

#[test]
fn after_an_unplanned_start_the_settings_are_checked_again() {
    let bench = Bench::at(Phase::SystemB);
    bench.world().running = None;
    bench.edit_journal(|state| state.nand_start = true);
    let engine = bench.engine();
    bench.kill(Phase::BootB);
    go(&engine, Go::Retry).unwrap_err();
    let sent = bench.sent();
    let write = sent.find("flash write").unwrap();
    for word in ["flash access ", "flash provision"] {
        assert!(sent.find(word).is_some_and(|at| at < write), "{word}");
    }
    assert!(!bench.journal().recheck);
}

fn userdata_that_is_not_factory(make: &str) {
    let bench = Bench::at(Phase::Access);
    bench.edit_journal(|state| state.written = false);
    let held = bench.base.join("userdata").join(make);
    if make.ends_with(".tar") {
        fs::write(&held, [0; 1024]).unwrap();
    } else {
        fs::create_dir(&held).unwrap();
    }
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
    assert_eq!(view(&engine).problem.unwrap().checks, ["userdata"]);
    assert!(!bench.journal().written);
    assert!(held.exists());
}

#[test]
fn userdata_with_opendot_gets_nothing() {
    userdata_that_is_not_factory("opendot");
}

#[test]
fn userdata_with_a_first_backup_gets_nothing() {
    userdata_that_is_not_factory("opendot.before.tar");
}

#[test]
fn userdata_with_techo5_gets_nothing() {
    userdata_that_is_not_factory("techo5-linux");
}

#[test]
fn userdata_that_cannot_be_checked_is_not_called_an_earlier_installation() {
    for reason in [
        "has an upd_marker or is corrupted",
        "does not mount read-only, it may never have been formatted; this tool never formats it",
        "cannot be read in full",
    ] {
        let bench = Bench::at(Phase::Access);
        bench.edit_journal(|state| state.written = false);
        bench.fault(serde_json::json!({"access-check": reason}));
        let engine = bench.engine();
        assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE", "{reason}");
        let problem = view(&engine).problem.unwrap();
        assert_eq!(problem.checks, ["userdata-state"], "{reason}");
        assert!(!bench.journal().written, "{reason}");
    }
}

#[test]
fn a_changed_key_or_settings_file_is_not_sent() {
    for name in ["access/authorized_keys", "stage/api.key"] {
        let phase = if name.starts_with("stage") {
            Phase::Provision
        } else {
            Phase::Access
        };
        let bench = Bench::at(phase);
        damage(&bench.session.join("unit").join(name), "same size");
        let engine = bench.engine();
        assert_eq!(code(go(&engine, Go::Retry)), "E_HASH", "{name}");
        assert!(!bench.sent().contains("flash provision"), "{name}");
    }
    let bench = Bench::at(Phase::Cycle4);
    damage(&bench.session.join("unit/login"), "same size");
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_HASH");
    assert_eq!(bench.world().reports, 0);
}

#[test]
fn a_report_that_keeps_the_old_start_after_the_trial_is_judged() {
    let bench = Bench::at(Phase::Cycle4);
    bench.fault(serde_json::json!({"no-trial": true}));
    bench.world().tamper = Some(("seq", "00000009".into()));
    bench.world().tamper_from = 1;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_FLASHSTATE");
    assert!(bench.journal().result.unwrap().reserve.is_none());
}

#[test]
fn another_key_answering_the_trial_order_is_an_error() {
    let bench = Bench::at(Phase::Cycle4);
    bench.world().wrong_key_at_send = true;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_KEYS");
}

#[test]
fn a_plain_start_that_timed_out_stays_a_plain_start() {
    let bench = Bench::at(Phase::Cycle4);
    bench.world().stays = true;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_POWER");
    bench.world().stays = false;
    go(&engine, Go::Unplugged { sure: false }).unwrap();
    assert_eq!(view(&engine).screen, Screen::Done);
    assert_eq!(bench.world().bl2_calls, 0);
}

#[test]
fn a_release_older_than_one_seen_is_allowed_only_to_finish_what_was_written() {
    for (phase, expected) in [(Phase::SystemB, "Ready"), (Phase::Accept, "Refused")] {
        let bench = Bench::at(phase);
        let floor = bench.root.join("data");
        fs::create_dir_all(&floor).unwrap();
        fs::write(floor.join("release-serial"), "9\n").unwrap();
        let engine = bench.engine();
        let state = loop {
            let state = format!("{:?}", view(&engine).release.state);
            if state != "Loading" {
                break state;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(state, expected, "{phase:?}");
    }
}

fn with_a_release_that_names_u_boot(phase: Phase) -> Bench {
    let bench = Bench::at(phase);
    let files = release_with(&bench.base, 3, 5, "installed");
    for (name, data) in &files {
        let path = match name.as_str() {
            release::JSON_NAME | release::SIGNATURE_NAME => name.clone(),
            _ => release::path_of(name.strip_prefix("file-").unwrap_or(name)),
        };
        assert!(bench.session.join(&path).is_file(), "{path}");
        fs::write(bench.session.join(path), data).unwrap();
    }
    let digest = opendot_flasher::core::bytes::sha(&files[release::JSON_NAME]);
    bench.edit_journal(|state| state.release.as_mut().unwrap().digest = digest);
    bench
}

#[test]
fn a_release_that_names_u_boot_is_allowed_only_to_finish_what_was_written() {
    let bench = with_a_release_that_names_u_boot(Phase::SystemB);
    let engine = bench.engine();
    until_ready(&engine, "Ready");
    proceed(&engine);
    assert_eq!(view(&engine).screen, Screen::Done);
    for slot in ["a", "b"] {
        let old = fs::read(bench.base.join(format!("installed_{slot}.fit"))).unwrap();
        assert!(bench.volume(&format!("uboot_{slot}")).starts_with(&old));
    }
    let bench = with_a_release_that_names_u_boot(Phase::Accept);
    let engine = bench.engine();
    until_ready(&engine, "Refused");
    assert_eq!(code(go(&engine, Go::Retry)), "E_RELEASE");
    bench.nothing_written();
}

#[test]
fn a_new_release_that_names_u_boot_is_refused() {
    let bench = Bench::new();
    *bench.server.files.lock().unwrap() = release_with(&bench.base, 3, 5, "installed");
    let engine = bench.engine();
    until_ready(&engine, "Refused");
    let details = view(&engine).details;
    let told = |line: &String| line.contains("do not name linux");
    assert!(details.iter().any(told), "{details:?}");
}

#[test]
fn a_journal_that_lacks_a_fact_of_its_phase_is_refused() {
    let bench = Bench::at(Phase::SystemB);
    type Change = fn(&mut journal::Journal);
    let changes: [Change; 8] = [
        |state| state.unit = None,
        |state| state.dump = 0,
        |state| drop(state.volumes.remove("cache")),
        |state| state.release = None,
        |state| state.acceptance = None,
        |state| drop(state.files.remove("unit/login")),
        |state| state.attached = false,
        |state| state.baseline = None,
    ];
    let good = fs::read(bench.session.join(journal::NAME)).unwrap();
    for (index, change) in changes.into_iter().enumerate() {
        fs::write(bench.session.join(journal::NAME), &good).unwrap();
        bench.edit_journal(change);
        let refused = SimpleEngine::open(bench.setup()).err();
        assert_eq!(refused.unwrap().code, "E_SESSION", "{index}");
    }
    fs::write(bench.session.join(journal::NAME), &good).unwrap();
    assert!(SimpleEngine::open(bench.setup()).is_ok());
}

fn interrupted(engine: &SimpleEngine) -> bool {
    view(engine).problem.unwrap().interrupted
}

#[test]
fn a_plug_stop_during_a_write_can_be_tried_again_without_a_power_cycle() {
    let bench = Bench::at(Phase::SystemB);
    bench.world().cuts = vec![("flash write system_b", Cut::Power)];
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    go(&engine, Go::Retry).unwrap_err();
    let stop = stopped(&engine);
    assert_eq!(stop.1, ProblemKind::Plug);
    assert!(interrupted(&engine));
    assert_eq!(
        code(go(&engine, Go::Unplugged { sure: false })),
        "E_CONFIRM"
    );
    let cycles = bench.world().cycles;
    assert_eq!(code(go(&engine, Go::Retry)), "E_SILENT");
    assert_eq!(stopped(&engine), stop);
    assert!(interrupted(&engine));
    assert_eq!(bench.world().cycles, cycles);
}

#[test]
fn a_plug_stop_is_left_when_the_flasher_answers_again() {
    let bench = Bench::at(Phase::SystemB);
    let engine = bench.engine();
    bench.world().console = true;
    assert_eq!(code(go(&engine, Go::Retry)), "E_TOOL");
    assert!(!interrupted(&engine));
    let cycles = bench.world().cycles;
    assert_eq!(code(go(&engine, Go::Retry)), "E_SILENT");
    assert_eq!(stopped(&engine).1, ProblemKind::Plug);
    bench.world().console = false;
    bench.kill(Phase::BootB);
    let _ = go(&engine, Go::Retry);
    assert_eq!(bench.journal().phase, Phase::BootB);
    assert_eq!(bench.world().cycles, cycles);
}

#[test]
fn closing_the_program_ends_the_wait_for_a_report() {
    let bench = Bench::at(Phase::FirstReport);
    bench.world().reach_down = true;
    let engine = bench.engine();
    bench.clock.closing.store(true, Ordering::SeqCst);
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    let journal = bench.journal();
    assert_eq!(journal.phase, Phase::FirstReport);
    assert!(!journal.silent_again);
}

#[test]
fn the_flash_counts_as_attached_before_the_order_is_sent() {
    let bench = Bench::at(Phase::Accept);
    bench.world().cuts = vec![("flash attach", Cut::Cable)];
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    assert!(bench.journal().attached);
    assert!(!view(&engine).untouched);
}

#[test]
fn a_check_that_was_interrupted_is_made_again() {
    let bench = Bench::at(Phase::SystemB);
    bench.change_volume("system_a", &[7; 64]);
    bench.world().cuts = vec![("flash verify", Cut::Cable)];
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    assert_eq!(code(go(&engine, Go::Retry)), "E_FLASHSTATE");
    assert!(!bench.sent().contains("flash write"));
}

#[test]
fn a_start_that_did_not_pass_the_examination_is_not_counted() {
    let bench = Bench::at(Phase::SystemB);
    bench.world().cuts = vec![("flash verify", Cut::Cable)];
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    drop(engine);
    bench.edit_journal(|state| *state.cold_starts.last_mut().unwrap() = "another".into());
    let starts = bench.journal().cold_starts;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_POWER");
    assert_eq!(bench.journal().cold_starts, starts);
}

#[test]
fn settings_that_are_not_the_first_ones_of_this_echo_are_not_put_back() {
    let bench = Bench::at(Phase::Done);
    bench.edit_journal(|state| state.baseline.as_mut().unwrap().bytes += 1);
    let engine = bench.engine();
    assert_eq!(code(restore(&engine)), "E_FLASHSTATE");
    assert!(!bench.sent().contains("flash provision"));
}

#[test]
fn a_journal_that_contradicts_itself_is_refused() {
    type Change = fn(&mut journal::Journal);
    let cases: [(Phase, Change); 27] = [
        (Phase::Form, |state| state.second.state = SecondState::Lost),
        (Phase::Form, |state| state.second.folder = Some("/x".into())),
        (Phase::Second, |state| {
            state.second.state = SecondState::Declined
        }),
        (Phase::Access, |state| {
            state.acceptance.as_mut().unwrap().boot_id = "unrelated".into()
        }),
        (Phase::Access, |state| {
            state.acceptance.as_mut().unwrap().order = "any".into()
        }),
        (Phase::Access, |state| state.acceptance = None),
        (Phase::VerifyAgain, |state| {
            state.damaged = journal::SAVED.map(str::to_owned).into()
        }),
        (Phase::Done, |state| state.trial = None),
        (Phase::Done, |state| {
            state.trial.as_mut().unwrap().back_b = false
        }),
        (Phase::Done, |state| {
            state.result.as_mut().unwrap().started = false
        }),
        (Phase::Restored, |state| {
            state.restore.as_mut().unwrap().volumes_done = false
        }),
        (Phase::SystemB, |state| state.recovery = true),
        (Phase::SystemB, |state| state.written = false),
        (Phase::SystemB, |state| {
            state.write = Some(journal::Open {
                step: Phase::SystemA,
                volume: Some("system_a".into()),
            })
        }),
        (Phase::Accept, |state| {
            state.baseline = Some(journal::Sum {
                bytes: 1,
                sha256: String::new(),
            })
        }),
        (Phase::Provision, |state| {
            state.restart = Some(journal::Restart::Ram)
        }),
        (Phase::Trial, |state| state.trial = None),
        (Phase::Trial, |state| {
            state.trial.as_mut().unwrap().boot_before.clear()
        }),
        (Phase::Trial, |state| {
            state.trial.as_mut().unwrap().boot_before = state.cold_starts[0].clone()
        }),
        (Phase::Done, |state| {
            let trial = state.trial.as_mut().unwrap();
            trial.boot_a = Some(trial.boot_before.clone())
        }),
        (Phase::Done, |state| {
            state.trial.as_mut().unwrap().boot_a = Some(state.cold_starts[0].clone())
        }),
        (Phase::Done, |state| {
            state.write = Some(journal::Open {
                step: Phase::Done,
                volume: None,
            })
        }),
        (Phase::Done, |state| {
            state.restart = Some(journal::Restart::Armed)
        }),
        (Phase::Restored, |state| {
            state.restart = Some(journal::Restart::Armed)
        }),
        (Phase::Restored, |state| {
            state.write = Some(journal::Open {
                step: Phase::Restore,
                volume: None,
            })
        }),
        (Phase::Restored, |state| {
            state.restore.as_mut().unwrap().verified = false
        }),
        (Phase::Cleanup, |state| {
            state.restore.as_mut().unwrap().verified = false
        }),
    ];
    for (index, (phase, change)) in cases.into_iter().enumerate() {
        let bench = Bench::at(phase);
        SimpleEngine::open(bench.setup()).unwrap_or_else(|stop| panic!("{index} {stop}"));
        bench.edit_journal(change);
        let refused = SimpleEngine::open(bench.setup()).err();
        assert_eq!(
            refused.map(|stop| stop.code),
            Some("E_SESSION".into()),
            "{index}"
        );
    }
}

#[test]
fn a_folder_whose_record_is_missing_is_not_taken_as_new() {
    for kept in ["factory", "dump-1", "release.json", "unit"] {
        let bench = Bench::new();
        fs::create_dir_all(&bench.session).unwrap();
        fs::set_permissions(&bench.session, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(bench.session.join(kept)).unwrap();
        let refused = SimpleEngine::open(bench.setup()).err();
        assert_eq!(refused.unwrap().code, "E_SESSION", "{kept}");
        assert!(!bench.session.join(journal::NAME).exists());
    }
}

fn identity_elsewhere(unit: Option<&str>) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(Phase::Accept);
    bench.edit_journal(|state| {
        state.idme_peb = state.idme_peb.map(|peb| peb + 1);
        if let Some(unit) = unit {
            state.unit = Some(unit.to_owned());
        }
    });
    let engine = bench.engine();
    bench.kill(Phase::Cycle2);
    let _ = go(&engine, Go::Retry);
    (bench, engine)
}

#[test]
fn another_echo_whose_identity_lies_elsewhere_is_not_attached() {
    let (bench, engine) = identity_elsewhere(Some(&"0".repeat(64)));
    assert_eq!(stopped(&engine).0, "E_DEVICE");
    assert!(!bench.sent().contains("flash attach"));
}

#[test]
fn the_same_echo_whose_identity_moved_is_attached() {
    let (bench, _engine) = identity_elsewhere(None);
    assert!(bench.sent().contains("flash attach"));
    assert!(bench.session.join("later-1/backup/manifest.json").is_file());
}

fn restore_with_an_ambiguous_table(other: bool) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(Phase::VerifyAll);
    bench.edit_journal(|state| state.nand_start = true);
    let path = bench.base.join("root/dev/mtd7");
    let mut flash = fs::read(&path).unwrap();
    copy(&mut flash, TABLE, Kind::DamagedTwin, Change::Nothing);
    if other {
        let volumes = &bench.plan.volumes;
        let identity = volumes.iter().find(|volume| volume.name == "idme_nand");
        readdress(&mut flash, identity.unwrap().id);
    }
    fs::write(&path, flash).unwrap();
    let engine = bench.engine();
    let _ = restore(&engine);
    assert!(bench.session.join("later-1/backup/manifest.json").is_file());
    (bench, engine)
}

#[test]
fn an_ambiguous_table_cannot_hide_a_different_echo_before_restore() {
    let (bench, engine) = restore_with_an_ambiguous_table(true);
    assert!(!bench.sent().contains("flash attach"));
    assert!(!bench.sent().contains("flash rollback"));
    assert_eq!(stopped(&engine).0, "E_DEVICE");
}

#[test]
fn an_ambiguous_table_allows_the_same_echo_to_finish_restore() {
    let (bench, engine) = restore_with_an_ambiguous_table(false);
    assert!(bench.sent().contains("flash attach"));
    assert_eq!(view(&engine).screen, Screen::Restored);
    bench.is_factory();
}

fn double_the_identity(bench: &Bench) {
    let volumes = &bench.plan.volumes;
    let volume = volumes.iter().find(|volume| volume.name == "idme_nand");
    let path = bench.base.join("root/dev/mtd7");
    let mut flash = fs::read(&path).unwrap();
    let id = volume.unwrap().id;
    copy(&mut flash, id, Kind::DamagedTwin, Change::Nothing);
    readdress(&mut flash, id);
    fs::write(&path, flash).unwrap();
}

fn doubled_and_moved(phase: Phase, next: Phase) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(phase);
    bench.edit_journal(|state| state.idme_peb = state.idme_peb.map(|peb| peb + 1));
    double_the_identity(&bench);
    let engine = bench.engine();
    bench.kill(next);
    let _ = go(&engine, Go::Retry);
    assert!(bench.session.join("later-1/backup/manifest.json").is_file());
    (bench, engine)
}

#[test]
fn a_moved_identity_that_is_doubled_is_not_attached_before_the_first_write() {
    let (bench, engine) = doubled_and_moved(Phase::Accept, Phase::Cycle2);
    assert_eq!(stopped(&engine), ("E_BACKUP".into(), ProblemKind::Retry));
    assert_eq!(view(&engine).problem.unwrap().checks, ["idme_nand"]);
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
}

#[test]
fn a_moved_identity_that_is_doubled_is_left_to_the_echo_after_the_first_write() {
    let (bench, _engine) = doubled_and_moved(Phase::VerifyAll, Phase::RamUboot);
    assert!(bench.sent().contains("flash attach"));
    assert_eq!(bench.journal().phase, Phase::RamUboot);
}

#[test]
fn a_slow_way_back_of_the_settings_asks_for_no_power_cut() {
    let bench = Bench::at(Phase::Done);
    let mut bench = bench;
    bench.slow_down("access undo");
    bench.world().cuts = vec![("flash access undo", Cut::Drop)];
    let engine = bench.engine();
    assert_eq!(code(restore(&engine)), "E_LINK");
    let cycles = bench.world().cycles;
    go(&engine, Go::Retry).unwrap();
    assert_eq!(view(&engine).screen, Screen::Restored);
    assert_eq!(bench.world().cycles, cycles);
    bench.is_factory();
}

#[test]
fn an_unplanned_start_after_the_volumes_begins_the_way_back_again() {
    let bench = Bench::at(Phase::Done);
    bench.world().cuts = vec![("flash access undo", Cut::Power)];
    let engine = bench.engine();
    assert_eq!(code(restore(&engine)), "E_LINK");
    bench.change_volume("cache", &[7; 64]);
    for _ in 0..4 {
        if view(&engine).screen == Screen::Restored {
            break;
        }
        let _ = follow(&engine);
    }
    assert_eq!(
        view(&engine).screen,
        Screen::Restored,
        "{:?}",
        view(&engine)
    );
    assert_eq!(bench.sent().matches("flash rollback factory").count(), 2);
    bench.is_factory();
}

#[test]
fn settings_that_could_not_be_put_back_are_tried_again_first() {
    let bench = Bench::at(Phase::Pair);
    bench.world().running = None;
    bench.edit_journal(|state| state.nand_start = true);
    let engine = bench.engine();
    let key = bench.session.join("unit/stage/api.key");
    let good = fs::read(&key).unwrap();
    damage(&key, "same size");
    assert_eq!(code(go(&engine, Go::Retry)), "E_HASH");
    fs::write(&key, good).unwrap();
    bench.kill(Phase::VerifyPair);
    let _ = go(&engine, Go::Retry);
    let sent = bench.sent();
    let pair = sent.find("flash write-pair").unwrap();
    assert!(sent.find("flash provision").is_some_and(|at| at < pair));
}

#[test]
fn userdata_that_already_holds_these_settings_keeps_them() {
    let bench = Bench::at(Phase::Access);
    bench.edit_journal(|state| state.written = false);
    let held = bench.base.join("userdata/techo5-linux");
    for (name, to) in [
        ("wpa_supplicant.conf", "wpa_supplicant.conf"),
        ("authorized_keys", "authorized_keys"),
        (
            "dropbear_ed25519_host_key",
            "dropbear/dropbear_ed25519_host_key",
        ),
        ("wlan-mac", "wlan-mac"),
    ] {
        let path = held.join(to);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(bench.session.join("unit/access").join(name), path).unwrap();
    }
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_DEVICE");
    assert!(held.join("wlan-mac").is_file());
}

#[test]
fn a_newer_release_seen_meanwhile_stops_an_unwritten_installation() {
    let bench = Bench::at(Phase::Accept);
    let engine = bench.engine();
    until_ready(&engine, "Ready");
    let floor = bench.root.join("data");
    fs::write(floor.join("release-serial"), "9\n").unwrap();
    assert_eq!(code(go(&engine, Go::Retry)), "E_RELEASE");
    assert!(!bench.sent().contains("flash attach"));
}

#[test]
fn a_release_overtaken_during_its_download_is_refused() {
    let bench = Bench::new();
    *bench.server.raise.lock().unwrap() = Some(bench.root.join("data"));
    let engine = bench.engine();
    until_ready(&engine, "Refused");
}

fn until_ready(engine: &SimpleEngine, wanted: &str) {
    loop {
        let state = format!("{:?}", view(engine).release.state);
        if state != "Loading" {
            assert_eq!(state, wanted);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn a_changed_key_file_is_not_shown() {
    let bench = Bench::at(Phase::Done);
    let engine = bench.engine();
    engine.act(Action::Reveal).unwrap();
    let key = bench.session.join("unit/stage/api.key");
    let text = fs::read_to_string(&key).unwrap();
    let (mac, value) = text.split_once(' ').unwrap();
    let other = if value.starts_with('A') { "B" } else { "A" };
    fs::write(&key, format!("{mac} {other}{}", &value[1..])).unwrap();
    assert_eq!(code(engine.act(Action::Reveal)), "E_HASH");
}

#[test]
fn a_contradiction_between_two_good_reports_is_not_forgotten() {
    let bench = Bench::at(Phase::Cycle4);
    bench.world().late_try = 1;
    bench.world().tamper = Some(("seq", "00000009".into()));
    bench.world().tamper_from = 1;
    bench.world().tamper_until = Some(2);
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_FLASHSTATE");
    assert!(bench.journal().result.unwrap().reserve.is_none());
}

#[test]
fn the_start_of_the_other_slot_is_not_taken_for_the_way_home() {
    let bench = Bench::at(Phase::Cycle4);
    bench.world().tamper = Some(("boot", OLD_BOOT.into()));
    bench.world().tamper_from = 2;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_FLASHSTATE");
}

#[test]
fn the_second_start_after_silence_is_asked_for_once() {
    let bench = Bench::at(Phase::FirstReport);
    bench.world().reach_down = true;
    let engine = bench.engine();
    bench.clock.close_at_replug.store(true, Ordering::SeqCst);
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    assert_eq!(bench.clock.pulls.lock().unwrap().len(), 1);
    drop(engine);
    bench.clock.close_at_replug.store(false, Ordering::SeqCst);
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    assert_eq!(view(&engine).screen, Screen::Done);
    assert_eq!(bench.clock.pulls.lock().unwrap().len(), 1);
}

#[test]
fn a_failed_examination_is_made_again_on_the_same_connection() {
    let bench = Bench::at(Phase::SystemB);
    bench.edit_journal(|state| *state.cold_starts.last_mut().unwrap() = "another".into());
    bench.world().spoil = Some(("get echo", "run/od1/files/echo"));
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_SIZE");
    bench.kill(Phase::BootB);
    let _ = go(&engine, Go::Retry);
    assert_eq!(bench.sent().matches("get echo").count(), 2);
}

#[test]
fn an_unreadable_device_list_is_not_a_cut_power() {
    let bench = Bench::at(Phase::SystemB);
    bench.world().running = None;
    bench.world().unknown_presence = true;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_POWER");
    assert_eq!(bench.world().bl2_calls, 0);
}

fn cut_before_the_detach(cut: Cut) {
    let bench = Bench::at(Phase::Done);
    bench.world().cuts = vec![("flash detach", cut)];
    let engine = bench.engine();
    assert_eq!(code(restore(&engine)), "E_LINK");
    assert_eq!(bench.journal().phase, Phase::Cleanup);
    assert_eq!(stopped(&engine).1, ProblemKind::Retry);
    drop(engine);
    let engine = bench.engine();
    assert!(view(&engine).restoring);
    for _ in 0..6 {
        if view(&engine).screen == Screen::Restored {
            break;
        }
        let _ = follow(&engine);
    }
    assert_eq!(
        view(&engine).screen,
        Screen::Restored,
        "{:?}",
        view(&engine)
    );
    assert_eq!(bench.journal().phase, Phase::Restored);
    bench.is_factory();
}

#[test]
fn a_detach_that_was_not_sent_is_sent_after_all() {
    cut_before_the_detach(Cut::Dead);
}

#[test]
fn a_power_cut_before_the_detach_is_not_yet_restored() {
    cut_before_the_detach(Cut::Power);
}

#[test]
fn every_instance_has_its_own_nonce() {
    let bench = Bench::new();
    let first = bench.engine().snapshot().nonce;
    let second = bench.engine().snapshot().nonce;
    assert!(!first.is_empty() && first != second);
}
