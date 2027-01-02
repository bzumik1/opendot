mod simple_common;

use serde_json::json;
use simple_common::*;
use std::fs;
use std::sync::Arc;

fn asked(bench: &Bench) -> Arc<SimpleEngine> {
    let engine = bench.engine();
    assert!(view(&engine).can_restore);
    go(&engine, Go::RestoreAsk).unwrap();
    engine
}

fn restored(bench: &Bench, engine: &SimpleEngine) {
    assert!(!view(engine).restoring);
    let now = view(engine);
    assert_eq!(now.screen, Screen::Restored, "{now:?}");
    assert!(!now.can_restore);
    bench.is_factory();
}

#[test]
fn the_way_back_from_done_dumps_first() {
    let bench = Bench::at(Phase::Done);
    let engine = asked(&bench);
    go(&engine, Go::RestoreCancel).unwrap();
    assert_eq!(view(&engine).screen, Screen::Done);
    assert_eq!(code(go(&engine, Go::Restore { sure: true })), "E_STATE");
    restore(&engine).unwrap();
    restored(&bench, &engine);
    assert!(bench.session.join("later-1/backup/manifest.json").is_file());
    let sent = bench.sent();
    let dumped = sent.find(" nand ").unwrap();
    assert!(dumped < sent.find("flash attach").unwrap());
}

#[test]
fn after_a_start_from_the_nand_another_misc_stops_before_attach() {
    let bench = Bench::at(Phase::Done);
    bench.change_volume("misc", &[]);
    let engine = asked(&bench);
    assert_eq!(code(go(&engine, Go::Restore { sure: true })), "E_DEVICE");
    let (_, kind) = stopped(&engine);
    assert_eq!(kind, ProblemKind::Help);
    assert!(
        view(&engine)
            .problem
            .unwrap()
            .checks
            .contains(&"misc".to_owned())
    );
    assert!(!bench.sent().contains("flash attach"));
}

#[test]
fn a_window_missed_on_the_way_back_is_only_tried_again() {
    let bench = Bench::at(Phase::Done);
    bench.world().miss = vec![1];
    let engine = asked(&bench);
    assert!(!view(&engine).restoring);
    assert_eq!(code(go(&engine, Go::Restore { sure: true })), "E_BL2");
    assert!(view(&engine).restoring);
    drop(engine);
    let engine = bench.engine();
    assert!(view(&engine).restoring);
    go(&engine, Go::Retry).unwrap();
    restored(&bench, &engine);
}

#[test]
fn a_way_back_before_provision_removes_only_the_access_files() {
    let bench = Bench::at(Phase::Provision);
    let engine = asked(&bench);
    go(&engine, Go::Restore { sure: true }).unwrap();
    restored(&bench, &engine);
}

#[test]
fn an_interrupted_provision_is_taken_back_with_its_first_backup() {
    let bench = Bench::at(Phase::Provision);
    let user = bench.base.join("userdata");
    fs::create_dir(user.join("opendot")).unwrap();
    fs::write(user.join("opendot.before.tar"), [0; 1024]).unwrap();
    let engine = asked(&bench);
    go(&engine, Go::Restore { sure: true }).unwrap();
    restored(&bench, &engine);
}

fn unwatched_way_back(changes: Option<(usize, &'static str)>) -> Bench {
    let bench = Bench::at(Phase::Provision);
    let engine = asked(&bench);
    bench.world().blind = true;
    bench.world().changes = changes;
    go(&engine, Go::Restore { sure: true }).unwrap();
    restored(&bench, &engine);
    bench
}

#[test]
fn a_way_back_that_nobody_could_watch_asks_for_one_unplugging() {
    let bench = unwatched_way_back(None);
    assert_eq!(bench.world().bl2_calls, 1);
    assert_eq!(bench.journal().later, 0);
}

#[test]
fn a_volume_that_changed_out_of_sight_is_brought_back_again() {
    let bench = unwatched_way_back(Some((1, "boot_a")));
    assert_eq!(bench.world().bl2_calls, 3);
    assert_eq!(bench.journal().later, 1);
}

#[test]
fn a_volume_that_changed_out_of_sight_is_noticed_after_the_program_was_closed() {
    let bench = Bench::at(Phase::Provision);
    let engine = asked(&bench);
    bench.world().blind = true;
    bench.world().changes = Some((1, "boot_a"));
    let starts = bench.journal().cold_starts.len();
    bench.kill_when(move |journal| journal.cold_starts.len() > starts);
    assert!(go(&engine, Go::Restore { sure: true }).is_err());
    drop(engine);
    let state = bench.journal();
    assert!(state.restore.is_some_and(|back| back.volumes_done) && !state.nand_start);
    assert_ne!(bench.volume("boot_a"), bench.factory("boot_a"));
    let engine = bench.engine();
    follow(&engine).unwrap();
    restored(&bench, &engine);
    assert_eq!(bench.journal().later, 1);
}

#[test]
fn a_folder_that_cannot_be_removed_ends_in_a_stop_and_not_in_a_loop() {
    let bench = Bench::at(Phase::Provision);
    fs::create_dir(bench.base.join("userdata/opendot")).unwrap();
    let engine = asked(&bench);
    assert_eq!(code(go(&engine, Go::Restore { sure: true })), "E_DEVICE");
    assert_eq!(stopped(&engine), ("E_DEVICE".into(), ProblemKind::Help));
    assert_eq!(bench.sent().matches("flash provision").count(), 1);
}

fn cut_on_the_way_back(
    phase: Phase,
    faults: serde_json::Value,
    command: Option<(&'static str, Cut)>,
) {
    let bench = Bench::at(phase);
    if command.is_none() {
        bench.fault(faults);
    }
    bench.world().cuts = command.into_iter().collect();
    let engine = asked(&bench);
    assert_eq!(code(go(&engine, Go::Restore { sure: true })), "E_LINK");
    for _ in 0..4 {
        let now = view(&engine);
        if now.screen == Screen::Restored {
            break;
        }
        let _ = follow(&engine);
    }
    restored(&bench, &engine);
}

#[test]
fn a_torn_volume_on_the_way_back_is_brought_back_again() {
    cut_on_the_way_back(
        Phase::VerifyAll,
        json!({"tear": {"volume": "system_a"}}),
        None,
    );
}

#[test]
fn a_torn_loader_on_the_way_back_is_brought_back_again() {
    cut_on_the_way_back(Phase::Close, json!({"tear": {"volume": "uboot_b"}}), None);
}

#[test]
fn a_power_cut_after_userdata_was_restored_is_finished() {
    cut_on_the_way_back(Phase::VerifyAll, json!({"restored": true}), None);
}

#[test]
fn a_power_cut_while_the_access_files_go_is_finished() {
    cut_on_the_way_back(Phase::VerifyAll, json!({"access-undo": true}), None);
}

#[test]
fn a_cable_cut_while_userdata_goes_back_is_finished() {
    cut_on_the_way_back(
        Phase::VerifyAll,
        json!({}),
        Some(("flash rollback userdata", Cut::Cable)),
    );
}

#[test]
fn a_cable_cut_while_the_access_files_go_is_finished() {
    cut_on_the_way_back(
        Phase::VerifyAll,
        json!({}),
        Some(("flash access undo", Cut::Cable)),
    );
}
