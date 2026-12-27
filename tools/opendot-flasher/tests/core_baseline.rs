mod common;

use common::*;
use opendot_flasher::api::{Backend, LinkKind, Stamped, StepInput};
use opendot_flasher::core::bl2::First;

fn unit(kind: &str) -> Bench {
    let bench = Bench::new();
    bench.sim(&["remake", kind]);
    bench
}

fn contents(bench: &Bench) -> Vec<Vec<u8>> {
    let names = ["uboot_a", "uboot_b", "misc", "boot_a", "system_a", "cache"];
    names.iter().map(|name| bench.volume(name)).collect()
}

#[test]
fn a_stamped_pair_is_named_and_never_written() {
    let bench = unit("stamped");
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("backup")).unwrap();
    assert_eq!(
        engine.snapshot().stamped,
        Some(Stamped::Reported("reported"))
    );
    assert_eq!(code(bench.drive(&engine, None)), "E_STAMPED");
    let now = engine.snapshot();
    let pair = Stamped::Pair {
        label: "0.9.0".to_owned(),
        sequence: 11,
    };
    assert_eq!(
        (now.at.as_str(), now.stamped),
        ("forward/extract", Some(pair))
    );
    assert!(!now.can_rollback);
    assert_eq!(contents(&bench), before);
}

#[test]
fn bl2_that_begins_with_copy_b_is_refused_before_anything_is_written() {
    let bench = unit("copy-b");
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_BL2");
    assert_eq!(engine.snapshot().at, "forward/extract");
    assert_eq!(contents(&bench), before);
}

#[test]
fn an_unclear_choice_of_bl2_is_told() {
    let bench = unit("no-choice");
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("copy")).unwrap();
    let now = engine.snapshot();
    assert_eq!(now.first, Some(First::Unclear));
    assert!(
        now.log
            .iter()
            .any(|line| line.contains("does not show for certain"))
    );
}

#[test]
fn misc_that_changed_since_the_backup_stops_the_write_of_uboot() {
    let bench = Bench::new();
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("uboot-a")).unwrap();
    assert_eq!(engine.snapshot().first, Some(First::A));
    assert_eq!(engine.snapshot().link, LinkKind::Serial);
    let path = bench.base.join("vol/misc");
    let mut misc = std::fs::read(&path).unwrap();
    misc[0x366] = 0x9f;
    std::fs::write(&path, misc).unwrap();
    let result = step(&engine, "forward/uboot-a", StepInput::default());
    assert_eq!(code(result), "E_FLASHSTATE");
    assert!(!engine.snapshot().started);
    for name in ["uboot_a", "uboot_b"] {
        assert_eq!(bench.volume(name), bench.original(name));
    }
}
