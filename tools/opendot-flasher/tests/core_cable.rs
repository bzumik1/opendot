mod common;
use common::*;
use std::sync::OnceLock;

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES.get_or_init(|| Stages::build(&["backup", "attach-1"]))
}

#[test]
fn flipped_bits_in_both_directions_are_found_and_sent_again() {
    let bench = stages().from("backup");
    {
        let mut wire = bench.wire();
        for i in 0..12u64 {
            wire.corrupt.push((40000 + i * 700001, true));
        }
        for i in 0..6u64 {
            wire.corrupt.push((60000 + i * 400003, false));
        }
    }
    let engine = bench.engine().unwrap();
    let mut refused = 0;
    while let Err(stop) = bench.drive(&engine, Some("cold-a")) {
        assert!(
            (stop.code == "E_LINE" || stop.text == "The Echo did not start the command.")
                && refused < 6,
            "{stop:?}"
        );
        refused += 1;
    }
    assert!(bench.wire().flipped > 10, "{}", bench.wire().flipped);
    assert_eq!(
        written(&engine.snapshot().verified),
        ["system_b", "boot_b", "cache"]
    );
}

#[test]
fn a_damaged_write_command_is_refused_and_the_step_can_be_repeated() {
    let bench = stages().from("attach-1");
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    bench.wire().damage = Some("flash write ");
    let stop = bench.drive(&engine, Some("cold-a")).unwrap_err();
    assert_eq!((stop.code.as_str(), bench.wire().flipped), ("E_LINE", 1));
    assert!(written(&engine.snapshot().verified).is_empty());
    bench.drive(&engine, Some("cold-a")).unwrap();
    assert_eq!(
        written(&engine.snapshot().verified),
        ["system_b", "boot_b", "cache"]
    );
}

#[test]
fn a_pulled_cable_during_a_transfer_continues_where_it_stopped() {
    let bench = stages().from("attach-1");
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    let start = bench.wire().sent;
    bench.wire().drop_after = Some(start + 400000);
    assert_eq!(
        code(step(&engine, "forward/attach-1", StepInput::default())),
        "E_LINK"
    );
    assert_eq!(engine.snapshot().link, LinkKind::None);
    assert_eq!(engine.snapshot().at, "forward/system-b");
    let before = bench.wire().sent;
    bench.drive(&engine, Some("cold-a")).unwrap();
    let resent = bench.wire().sent - before;
    assert!(resent < 1_300_000, "{resent}");
    bench.drive(&engine, None).unwrap();
    assert_eq!(engine.snapshot().at, "forward/adopt");
}

#[test]
fn a_readback_that_differs_never_counts_as_written() {
    let bench = stages().from("attach-1");
    bench.faults("{\"flip\":\"boot_b\"}");
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(
        code(step(&engine, "forward/attach-1", StepInput::default())),
        "E_FLASH"
    );
    assert_eq!(engine.snapshot().at, "forward/boot-b");
    assert_eq!(written(&engine.snapshot().verified), ["system_b"]);
    bench.drive(&engine, Some("cold-a")).unwrap();
}
