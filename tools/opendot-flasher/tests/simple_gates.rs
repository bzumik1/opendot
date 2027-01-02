mod simple_common;

use simple_common::*;

#[test]
fn a_lost_cable_during_the_way_back_check_is_read_from_the_job() {
    let bench = Bench::at(Phase::Accept);
    bench.world().cuts = vec![("flash rollback factory", Cut::Cable)];
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    assert!(bench.journal().acceptance.is_none());
    bench.run_until(&engine, Phase::Cycle2);
    assert!(bench.journal().acceptance.is_some());
    let sent = bench.sent();
    assert_eq!(sent.matches("flash rollback factory").count(), 1);
    bench.nothing_written();
}

#[test]
fn without_the_proof_of_the_way_back_nothing_is_written() {
    let bench = Bench::at(Phase::Accept);
    bench.world().spoil = Some(("flash rollback factory", "run/od1/files/factory/sums"));
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_FLASH");
    assert!(bench.journal().acceptance.is_none());
    assert_eq!(bench.journal().phase, Phase::Accept);
    bench.nothing_written();
}

#[test]
fn a_power_cut_during_the_way_back_check_begins_with_a_new_dump() {
    let bench = Bench::at(Phase::Accept);
    bench.world().cuts = vec![("flash rollback factory", Cut::Power)];
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_LINK");
    bench.run_until(&engine, Phase::Identify);
    let state = bench.journal();
    assert_eq!(state.dump, 2);
    assert!(state.acceptance.is_none());
    bench.nothing_written();
}

#[test]
fn a_journal_with_one_cold_start_before_the_first_write_is_refused() {
    let bench = Bench::at(Phase::Access);
    bench.edit_journal(|state| {
        state.written = false;
        state.cold_starts.remove(0);
    });
    let refused = SimpleEngine::open(bench.setup()).err().unwrap();
    assert_eq!(refused.code, "E_SESSION");
    assert_eq!(bench.sent(), "");
}

fn other_unit(phase: Phase) {
    let bench = Bench::at(phase);
    bench.change_volume("idme_nand", b"another unit");
    let engine = bench.engine();
    let first = go(&engine, Go::Retry);
    assert_eq!(code(first), "E_DEVICE");
    assert_eq!(stopped(&engine), ("E_DEVICE".into(), ProblemKind::Help));
    let sent = bench.sent();
    for word in ["flash attach", "flash write", "flash access"] {
        assert!(!sent.contains(word), "{word} was sent");
    }
}

#[test]
fn another_unit_after_the_second_cold_start_is_refused() {
    other_unit(Phase::Cycle2);
}

#[test]
fn another_unit_after_the_dry_run_is_refused() {
    other_unit(Phase::Cycle3);
}

fn missed_after_the_first_write(phase: Phase, next: Phase) {
    let bench = Bench::at(phase);
    bench.world().miss = vec![1];
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_BL2");
    assert_eq!(stopped(&engine).1, ProblemKind::Plug);
    bench.run_until(&engine, next);
    assert!(bench.session.join("later-1/backup/manifest.json").is_file());
    let sent = bench.sent();
    let dumped = sent.rfind(" nand ").unwrap();
    assert!(sent[dumped..].contains("flash attach"));
}

#[test]
fn a_window_missed_at_the_restart_into_uboot_is_dumped_first() {
    missed_after_the_first_write(Phase::RamUboot, Phase::DryRun);
}

#[test]
fn a_window_missed_after_the_dry_run_is_dumped_first() {
    missed_after_the_first_write(Phase::Cycle3, Phase::VerifyAgain);
}

#[test]
fn a_failed_dry_run_offers_the_way_back() {
    let bench = Bench::at(Phase::RamUboot);
    bench.world().dry = Some("slot=a act=BOOT fit=ok rec=2 fc=0".into());
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_DRYRUN");
    assert_eq!(stopped(&engine), ("E_DRYRUN".into(), ProblemKind::Restore));
    assert!(!bench.sent().contains("write-pair"));
}

#[test]
fn a_wrong_flasher_on_the_cable_gets_nothing() {
    let bench = Bench::at(Phase::Access);
    let tool = bench.base.join("root/bin/opendot-flash");
    let mut text = std::fs::read_to_string(&tool).unwrap();
    text.push_str("\nexit 1\n");
    std::fs::write(&tool, text).unwrap();
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_TOOL");
    assert!(!bench.sent().contains("od1.sh"));
}

fn log_of_the_installer(change: impl Fn(&str) -> String) {
    let bench = Bench::new();
    std::fs::write(bench.base.join("dmesg"), change(INSTALLER_LOG)).unwrap();
    let engine = bench.engine();
    assert_eq!(code(confirm(&engine)), "E_DEVICE");
    assert_eq!(stopped(&engine), ("E_DEVICE".into(), ProblemKind::Help));
    assert!(!bench.sent().contains(" nand "));
    bench.nothing_written();
}

#[test]
fn a_system_that_would_reset_after_a_time_is_not_used() {
    log_of_the_installer(|log| log.replace("no deadman", "deadman 600 s"));
}

#[test]
fn a_system_that_did_not_open_the_watchdog_is_not_used() {
    log_of_the_installer(|log| {
        log.replace(
            "watchdog open, fed every 5 s",
            "watchdog not fed from here, the board resets soon",
        )
    });
}

#[test]
fn a_system_that_does_not_say_that_it_opened_the_watchdog_is_not_used() {
    log_of_the_installer(|log| log.replace("watchdog open, fed every 5 s", "up"));
}

#[test]
fn a_system_that_stopped_feeding_the_watchdog_is_not_used() {
    log_of_the_installer(|log| format!("{log}watchdog not fed from here, the board resets soon\n"));
}

#[test]
fn an_unreadable_answer_about_the_watchdog_is_asked_for_again() {
    for text in ["busybox grep -c 'watchdog o", "busybox grep -c 'watchdog n"] {
        let bench = Bench::new();
        bench.damage(text);
        let engine = bench.engine();
        to_backup(&engine);
        assert_eq!(bench.typed(text), 2);
    }
}

fn earlier_installation(second_copy_only: bool) {
    let bench = Bench::new();
    let builds = ["11".repeat(8), "22".repeat(8)];
    let record = SlotRecord {
        seq: 1,
        active: Slot::B,
        flags: 2,
        max_fail: 3,
        build_a: builds[0].clone(),
        build_b: builds[1].clone(),
    };
    let mut image = record_image(&record, bench.plan.limits.leb).unwrap();
    if second_copy_only {
        image[..64].fill(0xff);
    }
    bench.change_volume("cache", &image);
    let engine = bench.engine();
    to_backup(&engine);
    assert_eq!(code(go(&engine, Go::Backup)), "E_DEVICE");
    assert_eq!(stopped(&engine), ("E_DEVICE".into(), ProblemKind::Help));
    assert_eq!(view(&engine).problem.unwrap().checks, ["opendot"]);
    drop(engine);
    let engine = bench.engine();
    assert_eq!(view(&engine).problem.unwrap().checks, ["opendot"]);
    assert_eq!(bench.journal().phase, Phase::Read);
    assert!(bench.journal().volumes.is_empty());
    assert!(!bench.sent().contains("flash attach"));
    bench.nothing_written();
}

#[test]
fn an_echo_with_a_slot_record_is_refused_before_the_second_copy() {
    earlier_installation(false);
}

#[test]
fn one_sound_copy_of_the_slot_record_is_enough() {
    earlier_installation(true);
}
