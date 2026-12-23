mod common;
use common::*;
use std::fs;
use std::sync::OnceLock;

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES.get_or_init(|| Stages::build(&["attach-1", "attach-2", "attach-5", "adopt"]))
}

fn rollback(engine: &opendot_flasher::core::engine::Engine, at: &str) -> Outcome<Option<String>> {
    engine.act(Action::Rollback {
        at: at.to_owned(),
        input: StepInput::default(),
    })
}

fn order(engine: &opendot_flasher::core::engine::Engine) -> Vec<String> {
    engine
        .snapshot()
        .verified
        .iter()
        .filter(|line| line.starts_with("Way back: "))
        .map(|line| line.split(' ').nth(3).unwrap().to_owned())
        .collect()
}

#[test]
fn restores_every_volume_and_the_settings_uboot_first() {
    let bench = stages().from("adopt");
    let engine = bench.engine().unwrap();
    assert_eq!(code(rollback(&engine, "forward/adopt")), "E_CONFIRM");
    bench.power();
    bench.go_back(&engine).unwrap();
    assert_eq!(
        order(&engine),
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
    assert!(!bench.base.join(BASELINE).exists());
    assert_eq!(
        code(step(&engine, "rollback/done", StepInput::default())),
        "E_STATE"
    );
}

const BASELINE: &str = "userdata/opendot.before.tar";

fn edit(bench: &Bench, change: impl FnOnce(&mut serde_json::Value)) {
    let path = bench.session.join("session.json");
    let mut json = bench.session_json();
    change(&mut json);
    fs::write(path, serde_json::to_vec(&json).unwrap()).unwrap();
}

fn saved_other(bench: &Bench, other: &[u8]) {
    fs::write(bench.session.join("presave/opendot.tar"), other).unwrap();
    edit(bench, |json| {
        let sum = opendot_flasher::core::bytes::sha(other);
        for pointer in ["/presave", "/files/presave~1opendot.tar"] {
            let entry = json.pointer_mut(pointer).unwrap();
            entry["bytes"] = other.len().into();
            entry["sha256"] = sum.clone().into();
        }
    });
}

#[test]
fn the_first_backup_of_an_earlier_session_is_the_one_that_is_saved_and_brought_back() {
    let bench = stages().from("attach-1");
    let first = bench.userdata();
    let user = bench.base.join("userdata");
    let packed = std::process::Command::new("tar")
        .arg("-C")
        .arg(&user)
        .arg("-cf")
        .arg(bench.base.join(BASELINE))
        .arg("opendot")
        .status()
        .unwrap();
    assert!(packed.success());
    fs::write(user.join("opendot/name"), "left over").unwrap();
    let baseline = fs::read(bench.base.join(BASELINE)).unwrap();
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("cold-a")).unwrap();
    assert!(fs::read(bench.session.join("presave/opendot.tar")).unwrap() == baseline);
    assert!(fs::read(bench.base.join(BASELINE)).unwrap() == baseline);
    bench.go_back(&engine).unwrap();
    assert_eq!(bench.userdata(), first);
    bench.is_old();
}

#[test]
fn the_first_backup_is_brought_back_even_when_the_session_holds_another_one() {
    let bench = stages().from("attach-2");
    saved_other(&bench, b"the settings of another moment");
    let engine = bench.engine().unwrap();
    bench.go_back(&engine).unwrap();
    assert_eq!(bench.userdata(), Bench::new().userdata());
    bench.is_old();
}

#[test]
fn a_first_backup_missing_before_the_keys_were_written_changes_nothing() {
    let bench = stages().from("attach-2");
    edit(&bench, |json| json["provision"] = "started".into());
    fs::remove_file(bench.base.join(BASELINE)).unwrap();
    let before = bench.userdata();
    let engine = bench.engine().unwrap();
    bench.go_back(&engine).unwrap();
    let log = engine.snapshot().log.join("\n");
    assert!(log.contains("holds no first backup"), "{log}");
    assert_eq!(bench.userdata(), before);
    bench.is_old();
}

#[test]
fn a_first_backup_missing_after_the_keys_were_written_leaves_the_settings_and_says_so() {
    let bench = stages().from("attach-2");
    fs::remove_file(bench.base.join(BASELINE)).unwrap();
    let before = bench.userdata();
    let engine = bench.engine().unwrap();
    bench.go_back(&engine).unwrap();
    let shown = engine.snapshot();
    assert_eq!(shown.rollback, Some(Back::Done));
    assert_eq!(
        shown.verified.last().unwrap(),
        &format!("Way back: {}", opendot_flasher::core::engine::LEFT)
    );
    assert_eq!(bench.userdata(), before);
    bench.is_old();
}

#[test]
fn a_first_backup_that_differs_is_kept_in_the_session_before_it_is_used_up() {
    let bench = stages().from("attach-2");
    let other = b"the settings of another moment";
    saved_other(&bench, other);
    let held = fs::read(bench.base.join(BASELINE)).unwrap();
    bench.faults("{\"restored\":true}");
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.go_back(&engine)), "E_LINK");
    drop(engine);
    assert!(!bench.base.join(BASELINE).exists());
    assert!(fs::read(bench.session.join("presave/first.tar")).unwrap() == held);
    assert!(fs::read(bench.session.join("presave/opendot.tar")).unwrap() == other);
    let again = bench.engine().unwrap();
    bench.go_back(&again).unwrap();
    let shown = again.snapshot();
    assert!(
        shown
            .verified
            .last()
            .unwrap()
            .contains("VERIFIED userdata/opendot restored")
    );
    assert_eq!(bench.userdata(), Bench::new().userdata());
    bench.is_old();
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
    let first = if volume == "uboot_b" {
        ["uboot_b", "uboot_a"]
    } else {
        ["uboot_a", "uboot_b"]
    };
    assert_eq!(order(&again)[..2], first);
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

fn first_of_way_back(verified: &[String]) -> Option<&str> {
    verified
        .iter()
        .find(|line| line.starts_with("Way back: VERIFIED uboot_"))
        .and_then(|line| line.split(' ').nth(3))
}

fn order_with_torn(torn: &[&str], first: &str) {
    let bench = stages().from("attach-5");
    bench.power();
    for name in torn {
        fs::write(bench.base.join("vol").join(format!("{name}.torn")), "").unwrap();
    }
    let engine = bench.engine().unwrap();
    bench.go_back(&engine).unwrap();
    let snap = engine.snapshot();
    assert_eq!(snap.rollback, Some(Back::Done));
    assert_eq!(first_of_way_back(&snap.verified), Some(first));
    bench.is_old();
}

#[test]
fn begins_with_the_uboot_copy_that_does_not_start() {
    order_with_torn(&["uboot_b"], "uboot_b");
    order_with_torn(&["uboot_a"], "uboot_a");
}

#[test]
fn both_uboot_copies_broken_are_written_again_uboot_a_first() {
    order_with_torn(&["uboot_a", "uboot_b"], "uboot_a");
}
