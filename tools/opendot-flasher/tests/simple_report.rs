mod simple_common;

use serde_json::json;
use simple_common::*;

fn installed() -> Bench {
    Bench::at(Phase::Cycle4)
}

fn contradiction(change: impl FnOnce(&Bench), code_expected: &str) {
    let bench = installed();
    change(&bench);
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), code_expected);
    assert_eq!(
        stopped(&engine),
        (code_expected.to_owned(), ProblemKind::Restore)
    );
    assert!(view(&engine).can_restore);
    assert_eq!(bench.world().tried, 0);
    assert_eq!(bench.journal().phase, Phase::FirstReport);
    assert!(!bench.journal().silent_again);
    drop(engine);
    let engine = bench.engine();
    assert_eq!(stopped(&engine).1, ProblemKind::Restore);
}

fn field(name: &'static str, value: String) -> impl FnOnce(&Bench) {
    move |bench| bench.world().tamper = Some((name, value))
}

#[test]
fn another_host_key_stops_at_once() {
    contradiction(|bench| bench.world().wrong_key = true, "E_KEYS");
}

#[test]
fn another_slot_stops_at_once() {
    contradiction(field("slot", word("a")), "E_FLASHSTATE");
}

#[test]
fn another_record_number_stops_at_once() {
    contradiction(field("seq", "00000005".into()), "E_FLASHSTATE");
}

#[test]
fn another_start_reason_stops_at_once() {
    contradiction(field("reason", word("watchdog")), "E_FLASHSTATE");
}

#[test]
fn another_boot_image_stops_at_once() {
    contradiction(field("fit", "1".repeat(64)), "E_FLASHSTATE");
}

#[test]
fn another_uboot_stops_at_once() {
    contradiction(field("uboot", word("another")), "E_FLASHSTATE");
}

#[test]
fn a_trial_start_at_first_stops_at_once() {
    contradiction(field("trial", "00000001".into()), "E_FLASHSTATE");
}

#[test]
fn silence_is_waited_out_with_one_more_cold_start() {
    let bench = installed();
    bench.world().reach_down = true;
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    let now = view(&engine);
    assert_eq!(now.screen, Screen::Done);
    let result = now.result.unwrap();
    assert!(!result.started);
    assert!(bench.journal().silent_again);
    assert!(*bench.clock.offset.lock().unwrap() >= std::time::Duration::from_secs(1200));
    assert_eq!(bench.world().tried, 0);
    assert_eq!(bench.world().bl2_calls, 0);
}

#[test]
fn a_missing_address_is_its_own_result() {
    let bench = installed();
    bench.world().tamper = Some(("mac", "2".repeat(64)));
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_ADDRESS");
    assert_eq!(stopped(&engine), ("E_ADDRESS".into(), ProblemKind::Help));
    assert_eq!(bench.world().tried, 0);
    drop(engine);
    let engine = bench.engine();
    assert_eq!(stopped(&engine), ("E_ADDRESS".into(), ProblemKind::Help));
}

#[test]
fn slot_a_never_seen_leaves_the_reserve_unknown() {
    let bench = installed();
    bench.fault(json!({"no-trial": true}));
    let engine = bench.engine();
    go(&engine, Go::Retry).unwrap();
    let result = view(&engine).result.unwrap();
    assert!(result.started);
    assert_eq!(format!("{:?}", result.reserve), "Unknown");
    assert_eq!(bench.world().tried, 1);
}

#[test]
fn no_return_from_slot_a_is_told_and_the_trial_is_not_repeated() {
    let bench = installed();
    bench.world().mute_after = Some(2);
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_RETURN");
    assert_eq!(stopped(&engine), ("E_RETURN".into(), ProblemKind::Help));
    assert!(bench.journal().trial.unwrap().seen_a);
    drop(engine);
    let engine = bench.engine();
    assert_eq!(stopped(&engine), ("E_RETURN".into(), ProblemKind::Help));
    assert_eq!(code(go(&engine, Go::Retry)), "E_STATE");
    assert_eq!(stopped(&engine), ("E_RETURN".into(), ProblemKind::Help));
    assert_eq!(bench.world().tried, 1);
}

#[test]
fn silence_after_the_trial_order_is_not_success() {
    let bench = installed();
    bench.world().silent_after_try = true;
    let engine = bench.engine();
    assert_eq!(code(go(&engine, Go::Retry)), "E_RETURN");
    assert_eq!(bench.world().tried, 1);
}
