mod simple_common;

use opendot_flasher::api::Hardware;
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::od1::Od1;
use opendot_flasher::core::simple::holds_a_session;
use simple_common::common::DEVICE;
use simple_common::*;
use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

const OTHER_BOOT: &str = "33333333-3333-3333-3333-333333333333";

fn open_with_stall(bench: &Bench) -> Arc<SimpleEngine> {
    let mut setup = bench.setup();
    setup.tuning.stall = Duration::from_millis(1500);
    let engine = Arc::new(SimpleEngine::open(setup).unwrap());
    *bench.clock.person.lock().unwrap() = Arc::downgrade(&engine);
    engine
}

fn flasher(bench: &Bench) -> Od1 {
    let port = bench.echo.serial().unwrap();
    let mut od = Od1::new(port, bench.plan.clone(), bench.setup().tuning);
    od.probe().unwrap();
    od.start().unwrap();
    od
}

fn attach(bench: &Bench) -> Od1 {
    let mut od = flasher(bench);
    let state = bench.journal();
    let unit = match (state.phase, state.unit) {
        (Phase::Connect, None) => sha(&bench.factory("idme_nand")),
        (_, unit) => unit.unwrap(),
    };
    od.flash(&["attach".to_owned(), unit], &mut |_| {}).unwrap();
    od
}

fn asked_to_unplug(bench: &Bench) -> bool {
    bench
        .clock
        .plugs
        .lock()
        .unwrap()
        .contains(&PlugPhase::Unplug)
}

fn until_the_job_ends(bench: &Bench, engine: &SimpleEngine, phase: Phase) {
    std::thread::sleep(Duration::from_secs(5));
    bench.kill(phase);
    let _ = go(engine, Go::Retry);
    assert!(bench.journal().phase >= phase, "{:?}", view(engine));
}

#[test]
fn power_that_returns_in_the_countdown_asks_for_a_fresh_dump() {
    let bench = Bench::at(Phase::Cycle3);
    bench.world().presence = [
        Some(LinkKind::Serial),
        Some(LinkKind::None),
        Some(LinkKind::Serial),
    ]
    .into();
    let engine = bench.engine();
    bench.kill(Phase::VerifyAgain);
    let _ = go(&engine, Go::Retry);
    let journal = bench.journal();
    assert_eq!(journal.later, 1, "{:?}", view(&engine));
    assert!(!journal.nand_start);
    let sent = bench.sent();
    assert!(sent.find(" nand ").unwrap() < sent.find("flash attach").unwrap());
}

#[test]
fn a_detach_that_still_runs_is_waited_for_before_the_power_is_cut() {
    let mut bench = Bench::at(Phase::Accept);
    bench.slow_down("detach ");
    let engine = open_with_stall(&bench);
    assert_eq!(code(go(&engine, Go::Retry)), "E_TIMEOUT");
    assert_eq!(bench.journal().phase, Phase::Cycle2);
    assert_eq!(code(go(&engine, Go::Retry)), "E_TIMEOUT");
    assert!(!asked_to_unplug(&bench));
    until_the_job_ends(&bench, &engine, Phase::Open);
    assert_eq!(bench.sent().matches("flash detach").count(), 1);
}

#[test]
fn a_flash_that_is_still_attached_is_detached_before_the_power_is_cut() {
    let bench = Bench::at(Phase::Cycle2);
    drop(attach(&bench));
    let engine = bench.engine();
    bench.clock.closing.store(true, Ordering::SeqCst);
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    assert!(bench.sent().contains("flash detach"));
}

fn leave_a_detach_running(bench: &mut Bench) {
    bench.slow_down("detach ");
    let mut od = attach(bench);
    bench.world().cuts = vec![("flash detach", Cut::Drop)];
    let cut = od.flash(&["detach".to_owned()], &mut |_| {});
    assert_eq!(code(cut), "E_LINK");
}

#[test]
fn a_running_job_is_settled_before_the_first_look_at_the_hardware() {
    let mut bench = Bench::at(Phase::Connect);
    leave_a_detach_running(&mut bench);
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    assert_eq!(view(&engine).screen, Screen::Backup);
}

#[test]
fn a_running_job_is_settled_before_a_new_start_is_looked_at() {
    let mut bench = Bench::at(Phase::Read);
    bench.edit_journal(|state| state.cold_starts = vec![OLD_BOOT.to_owned()]);
    leave_a_detach_running(&mut bench);
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    assert_eq!(view(&engine).screen, Screen::Second);
}

#[test]
fn a_job_without_progress_ends_in_a_stop_that_only_offers_to_try_again() {
    let mut bench = Bench::at(Phase::SystemB);
    bench.slow_down("write system_b");
    let engine = open_with_stall(&bench);
    assert_eq!(code(go(&engine, Go::Retry)), "E_TIMEOUT");
    assert_eq!(stopped(&engine), ("E_TIMEOUT".into(), ProblemKind::Retry));
    let open = bench.journal().write.expect("the write is forgotten");
    assert_eq!(open.step, Phase::SystemB);
    assert!(!asked_to_unplug(&bench));
    until_the_job_ends(&bench, &engine, Phase::BootB);
}

#[test]
fn a_job_that_reports_progress_is_not_stopped() {
    let mut bench = Bench::at(Phase::SystemB);
    let tool = bench.base.join("root/bin/opendot-flash");
    let script = fs::read_to_string(&tool).unwrap();
    let (first, rest) = script.split_once('\n').unwrap();
    let ticks = "case \"$1 $2\" in \"write system_b\") for i in 1 2 3 4 5 6 7 8; do echo tick $i; sleep 0.5; done ;; esac";
    let script = format!("{first}\n{ticks}\n{rest}");
    fs::write(&tool, &script).unwrap();
    let mut plan = (*bench.plan).clone();
    plan.flash_tools
        .push(opendot_flasher::core::bytes::sha(script.as_bytes()));
    bench.plan = Arc::new(plan);
    let engine = open_with_stall(&bench);
    bench.kill(Phase::BootB);
    let _ = go(&engine, Go::Retry);
    assert_eq!(bench.journal().phase, Phase::BootB, "{:?}", view(&engine));
}

#[test]
fn a_start_that_was_already_seen_stops_before_anything_is_changed() {
    let bench = Bench::at(Phase::Done);
    let boot = bench.boot_id();
    bench.edit_journal(|state| {
        state.cold_starts = vec![OLD_BOOT.to_owned(), OTHER_BOOT.to_owned()];
        state.trial.as_mut().unwrap().boot_before = boot.clone();
        state.nand_start = false;
    });
    let engine = bench.engine();
    assert_eq!(code(restore(&engine)), "E_POWER");
    assert_eq!(stopped(&engine), ("E_POWER".into(), ProblemKind::Plug));
    assert_eq!(bench.journal().cold_starts, [OLD_BOOT, OTHER_BOOT]);
    power_cycle(&engine).unwrap();
    assert_eq!(view(&engine).screen, Screen::Restored);
}

#[test]
fn a_failed_power_cycle_does_not_leave_the_next_start_planned() {
    let bench = Bench::at(Phase::Read);
    drop(attach(&bench));
    let engine = bench.engine();
    bench.world().stays = true;
    assert_eq!(code(go(&engine, Go::Retry)), "E_POWER");
    bench.world().stays = false;
    let done = Command::new("python3")
        .arg(DEVICE)
        .arg("power")
        .arg(&bench.base)
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let generation = fs::read_to_string(bench.base.join("generation")).unwrap_or_default();
    bench.world().running = Some(generation);
    bench.kill(Phase::Identify);
    let _ = go(&engine, Go::Retry);
    assert_eq!(bench.journal().dump, 2, "{:?}", view(&engine));
}

#[test]
fn a_session_folder_that_cannot_be_listed_is_not_taken_for_empty() {
    let bench = Bench::new();
    let refused = holds_a_session(&bench.root.join("missing"));
    assert_eq!(refused.map_err(|stop| stop.code), Err("E_FILE".to_owned()));
}
