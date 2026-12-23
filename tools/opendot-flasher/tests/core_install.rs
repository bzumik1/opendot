mod common;
use common::*;
use std::fs;

#[test]
fn runs_whole_in_the_fixed_order_with_short_lines_and_leaves_other_volumes_alone() {
    let bench = Bench::new();
    let before = bench.userdata();
    let engine = bench.engine().unwrap();
    bench.drive(&engine, None).unwrap();
    let snap = engine.snapshot();
    assert!(snap.error.is_none(), "{:?}", snap.error);
    assert_eq!(snap.at, "forward/adopt");
    assert_eq!(
        written(&snap.verified),
        [
            "system_b", "boot_b", "cache", "cache", "system_a", "boot_a", "cache", "uboot_a",
            "uboot_b"
        ]
    );
    assert!(bench.wire().longest < 512, "{}", bench.wire().longest);
    for volume in bench
        .plan
        .volumes
        .iter()
        .filter(|v| !bench.plan.writable.contains(&v.name))
    {
        assert!(
            bench.volume(&volume.name) == bench.original(&volume.name),
            "{}",
            volume.name
        );
    }
    let after = bench.userdata();
    for (name, data) in &before {
        if name.starts_with("techo5-linux/") {
            assert_eq!(after.get(name), Some(data), "{name}");
        }
    }
    for name in [
        "opendot/api.key",
        "opendot/name",
        "opendot/satellite.args",
        "opendot/ota/approver.pub",
        "opendot/ota/control.pub",
        "opendot/ota/controller.pub",
        "opendot/ota/device.seed",
        "opendot/ota/install.pub",
    ] {
        assert!(after.contains_key(name), "{name}");
    }
    let key = engine.act(Action::Reveal).unwrap().unwrap();
    assert_eq!(
        String::from_utf8(after["opendot/api.key"].clone()).unwrap(),
        format!("{} {key}\n", bench.mac())
    );
    let text = format!("{:?}{:?}", snap.log, snap.verified)
        + &fs::read_to_string(bench.session.join("session.json")).unwrap();
    let seed = fs::read(bench.session.join("keys/stage/ota/device.seed")).unwrap();
    let seed_hex: String = seed.iter().map(|b| format!("{b:02x}")).collect();
    for secret in [key, seed_hex, bench.mac(), bench.mac().to_lowercase()] {
        assert!(!text.contains(&secret));
    }
    let unit = opendot_flasher::core::bytes::sha(&bench.volume("idme_nand"));
    assert!(!serde_json::to_string(&snap).unwrap().contains(&unit));
    assert!(snap.log.join("\n").contains("unit (not shown)"));
    assert!(!bench.base.join("root/run/od1/files/stage").exists());
}

#[test]
fn continues_from_session_json_after_every_single_action() {
    let bench = Bench::new();
    for _ in 0..60 {
        let engine = bench.engine().unwrap();
        let snap = engine.snapshot();
        let current = bench.plan.forward[snap.position].clone();
        if current.kind == opendot_flasher::core::plan::StepKind::Finish {
            break;
        }
        bench.next(&engine, &snap.at, &current).unwrap();
        engine.act(Action::Unlink).unwrap();
    }
    assert_eq!(bench.engine().unwrap().snapshot().at, "forward/adopt");
}
