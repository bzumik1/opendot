mod common;
use common::*;
use std::sync::OnceLock;

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES.get_or_init(|| Stages::build(&["attach-1", "attach-4", "attach-5"]))
}

fn cut(start: &str, volume: &str, at: &str) -> (Bench, opendot_flasher::core::engine::Engine) {
    let bench = stages().from(start);
    bench.faults(&format!("{{\"tear\":{{\"volume\":\"{volume}\"}}}}"));
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_LINK");
    assert_eq!(engine.snapshot().at, format!("forward/{at}"));
    assert!(bench.torn(volume));
    (bench, engine)
}

fn repeat(start: &str, volume: &str, at: &str) {
    let (bench, engine) = cut(start, volume, at);
    drop(engine);
    let again = bench.engine().unwrap();
    bench.drive(&again, None).unwrap();
    assert_eq!(again.snapshot().at, "forward/adopt");
}

fn back(start: &str, volume: &str, at: &str) {
    let (bench, engine) = cut(start, volume, at);
    drop(engine);
    let again = bench.engine().unwrap();
    again
        .act(Action::Rollback {
            at: format!("forward/{at}"),
            input: StepInput {
                phrase: Some("GO BACK".into()),
                ..Default::default()
            },
        })
        .unwrap();
    assert!(again.snapshot().started);
    bench.go_back(&again).unwrap();
    assert_eq!(again.snapshot().rollback, Some(Back::Done));
    bench.is_old();
}

#[test]
fn during_system_b_the_step_is_repeated() {
    repeat("attach-1", "system_b", "system-b");
}

#[test]
fn during_boot_b_the_step_is_repeated() {
    repeat("attach-1", "boot_b", "boot-b");
}

#[test]
fn during_cache_the_step_is_repeated() {
    repeat("attach-1", "cache", "record-first");
}

#[test]
fn during_uboot_a_the_step_is_repeated() {
    repeat("attach-4", "uboot_a", "uboot-a");
}

#[test]
fn during_uboot_b_the_step_is_repeated() {
    repeat("attach-5", "uboot_b", "uboot-b");
}

#[test]
fn during_system_b_the_way_back_still_works() {
    back("attach-1", "system_b", "system-b");
}

#[test]
fn during_boot_b_the_way_back_still_works() {
    back("attach-1", "boot_b", "boot-b");
}

#[test]
fn during_cache_the_way_back_still_works() {
    back("attach-1", "cache", "record-first");
}

#[test]
fn during_uboot_a_the_way_back_still_works() {
    back("attach-4", "uboot_a", "uboot-a");
}

#[test]
fn during_uboot_b_the_way_back_still_works() {
    back("attach-5", "uboot_b", "uboot-b");
}

#[test]
fn during_provision_the_first_saved_settings_stay_the_ones_to_go_back_to() {
    if std::env::var_os("OPENDOT_KIT_DIR").is_some() {
        println!("skipped: the provision fault exists only in the simulated script");
        return;
    }
    let bench = stages().from("attach-1");
    let before = bench.userdata();
    let saved = || std::fs::read(bench.session.join("presave/opendot.tar")).unwrap();
    bench.faults("{\"provision\":true}");
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_LINK");
    assert_eq!(engine.snapshot().at, "forward/provision");
    assert_ne!(bench.userdata(), before);
    let first = saved();
    drop(engine);
    let again = bench.engine().unwrap();
    bench.drive(&again, Some("cold-a")).unwrap();
    assert!(saved() == first);
    bench.go_back(&again).unwrap();
    assert_eq!(bench.userdata(), before);
    bench.is_old();
}
