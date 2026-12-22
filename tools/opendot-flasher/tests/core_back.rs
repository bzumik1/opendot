mod common;
use common::*;
use std::fs;
use std::sync::OnceLock;

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES.get_or_init(|| Stages::build(&["attach-5", "adopt"]))
}

fn rollback(engine: &opendot_flasher::core::engine::Engine, at: &str) -> Outcome<Option<String>> {
    engine.act(Action::Rollback {
        at: at.to_owned(),
        input: StepInput::default(),
    })
}

#[test]
fn restores_every_volume_and_the_settings_uboot_first() {
    let bench = stages().from("adopt");
    let engine = bench.engine().unwrap();
    assert_eq!(code(rollback(&engine, "forward/adopt")), "E_CONFIRM");
    bench.power();
    bench.go_back(&engine).unwrap();
    let steps: Vec<String> = engine
        .snapshot()
        .verified
        .iter()
        .filter(|line| line.starts_with("Way back: "))
        .map(|line| line.split(' ').nth(3).unwrap().to_owned())
        .collect();
    assert_eq!(
        steps,
        [
            "uboot_a",
            "uboot_b",
            "system_a",
            "boot_a",
            "cache",
            "system_b",
            "boot_b",
            "cache",
            "userdata/opendot"
        ]
    );
    bench.is_old();
    assert_eq!(bench.userdata(), Bench::new().userdata());
    assert_eq!(
        code(step(&engine, "rollback/done", StepInput::default())),
        "E_STATE"
    );
}

fn tear(volume: &str) {
    let bench = stages().from("adopt");
    bench.power();
    bench.faults(&format!("{{\"tear\":{{\"volume\":\"{volume}\"}}}}"));
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.go_back(&engine)), "E_LINK");
    assert!(bench.torn(volume));
    drop(engine);
    let again = bench.engine().unwrap();
    assert_eq!(again.snapshot().mode, Mode::Rollback);
    bench.go_back(&again).unwrap();
    assert_eq!(again.snapshot().rollback, Some(Back::Done));
    bench.is_old();
}

#[test]
fn goes_on_after_a_power_cut_during_uboot_a() {
    tear("uboot_a");
}

#[test]
fn goes_on_after_a_power_cut_during_uboot_b() {
    tear("uboot_b");
}

#[test]
fn goes_on_after_a_power_cut_during_system_b() {
    tear("system_b");
}

#[test]
fn goes_on_after_a_power_cut_during_boot_a() {
    tear("boot_a");
}

#[test]
fn goes_on_after_a_power_cut_during_cache() {
    tear("cache");
}

#[test]
fn both_uboot_copies_broken_is_told_as_a_case_for_help() {
    let bench = stages().from("attach-5");
    bench.power();
    let engine = bench.engine().unwrap();
    for (name, torn) in [("uboot_a", false), ("uboot_b", true)] {
        let file = bench.base.join("vol").join(name);
        let mut data = fs::read(&file).unwrap();
        data[5000] ^= 1;
        fs::write(&file, data).unwrap();
        if torn {
            fs::write(bench.base.join("vol").join(format!("{name}.torn")), "").unwrap();
        }
    }
    assert_eq!(code(bench.go_back(&engine)), "E_UBOOT");
}
