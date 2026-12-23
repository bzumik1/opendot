mod common;
use common::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::OnceLock;

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES.get_or_init(|| Stages::build(&["attach-1", "attach-2", "attach-4"]))
}

fn flip(path: &std::path::Path, at: usize) {
    let mut data = fs::read(path).unwrap();
    data[at] ^= 1;
    fs::write(path, data).unwrap();
}

#[test]
fn nothing_can_be_done_out_of_order() {
    let bench = Bench::new();
    let engine = bench.engine().unwrap();
    for step_def in bench.plan.forward.iter().skip(1) {
        assert_eq!(
            code(step(
                &engine,
                &format!("forward/{}", step_def.id),
                StepInput::default()
            )),
            "E_STATE",
            "{}",
            step_def.id
        );
    }
    assert_eq!(
        code(step(
            &engine,
            "forward/preflight",
            StepInput {
                confirm: vec!["unit".into()],
                ..Default::default()
            }
        )),
        "E_CONFIRM"
    );
    assert_eq!(
        code(engine.act(Action::Rollback {
            at: "forward/preflight".into(),
            input: StepInput {
                phrase: Some("GO BACK".into()),
                ..Default::default()
            },
        })),
        "E_STATE"
    );
    assert_eq!(code(engine.act(Action::Reveal)), "E_STATE");
}

#[test]
fn a_backup_changed_on_the_disk_stops_the_first_write() {
    let bench = stages().from("attach-1");
    flip(&bench.session.join("backup/mtd7/0002"), 1000);
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(
        code(step(&engine, "forward/attach-1", StepInput::default())),
        "E_BACKUP"
    );
    assert!(!bench.base.join("root/sys/class/ubi/ubi0").exists());
    bench.is_old();
}

#[test]
fn a_restarted_flasher_makes_the_flash_compared_again_before_the_first_write() {
    let bench = stages().from("attach-1");
    bench.power();
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(
        code(step(&engine, "forward/attach-1", StepInput::default())),
        "E_AGAIN"
    );
    assert_eq!(engine.snapshot().at, "forward/backup");
    let part = bench.session.join("backup/mtd7/0001");
    let stamp = fs::metadata(&part).unwrap().mtime_nsec();
    let seconds = fs::metadata(&part).unwrap().mtime();
    bench.drive(&engine, None).unwrap();
    let after = fs::metadata(&part).unwrap();
    assert_eq!((after.mtime(), after.mtime_nsec()), (seconds, stamp));
    assert_eq!(engine.snapshot().at, "forward/adopt");
}

#[test]
fn another_echo_is_refused_before_the_flash_is_opened_for_writing() {
    let bench = stages().from("attach-2");
    let peb = bench.session_json()["idmePeb"].as_u64().unwrap() as usize;
    let flash = bench.base.join("root/dev/mtd7");
    let mut data = fs::read(&flash).unwrap();
    data[peb * 278528 + 5000..peb * 278528 + 9000].fill(0x33);
    fs::write(&flash, data).unwrap();
    bench.power();
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(
        code(step(&engine, "forward/attach-2", StepInput::default())),
        "E_DEVICE"
    );
    assert!(!bench.base.join("root/sys/class/ubi/ubi0").exists());
}

#[test]
fn another_echo_behind_an_equal_flash_image_is_refused_by_its_fingerprint() {
    let bench = stages().from("attach-1");
    flip(&bench.base.join("vol/idme_nand"), 700);
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(
        code(step(&engine, "forward/attach-1", StepInput::default())),
        "E_DEVICE"
    );
    assert!(!bench.base.join("root/sys/class/ubi/ubi0").exists());
    let shown = serde_json::to_string(&engine.snapshot()).unwrap();
    for data in [bench.volume("idme_nand"), bench.original("idme_nand")] {
        assert!(!shown.contains(&hex_sha(&data)));
    }
}

#[test]
fn a_fingerprint_is_hidden_and_other_sums_are_not() {
    let sum = "0123456789abcdef".repeat(4);
    for (line, wanted) in [
        (format!("unit {sum}"), "unit (not shown)".to_owned()),
        (
            format!("this is another unit, its fingerprint is {sum}; stop"),
            "this is another unit, its fingerprint is (not shown); stop".to_owned(),
        ),
        (
            format!("boot_a SHA-256 {sum}"),
            format!("boot_a SHA-256 {sum}"),
        ),
        (format!("unit {}", &sum[1..]), format!("unit {}", &sum[1..])),
    ] {
        assert_eq!(opendot_flasher::core::engine::hide(&line), wanted);
    }
}

#[test]
fn satellite_args_that_set_an_output_are_refused() {
    let bench = Bench::new();
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("keys")).unwrap();
    let file = bench.session.join("keys/stage/satellite.args");
    for text in [
        "--output=x\n",
        "--volume=1\n\t --Output x\n",
        "--mic=Speaker0\n",
    ] {
        assert_eq!(
            code(put(&engine, "stage/satellite.args", text.as_bytes())),
            "E_KEYS",
            "{text}"
        );
        assert!(!file.exists());
    }
    put(&engine, "stage/satellite.args", b"--gain=2\n").unwrap();
    assert!(file.exists());
}

#[test]
fn a_flash_changed_behind_the_back_of_the_session_is_refused() {
    let bench = stages().from("attach-2");
    flip(&bench.base.join("vol/boot_b"), 600);
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(
        code(step(&engine, "forward/attach-2", StepInput::default())),
        "E_FLASHSTATE"
    );
}

#[test]
fn uboot_b_needs_fit_sha256_from_the_new_uboot() {
    let bench = stages().from("attach-4");
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("fit-1")).unwrap();
    let report = bench.report(&engine, None);
    let body = report
        .trim_end()
        .strip_prefix("OPENDOT-REPORT 1 ")
        .unwrap()
        .split(" sum=")
        .next()
        .unwrap()
        .to_owned();
    let start = body.find("fit=").unwrap();
    let body = format!("{}fit=none{}", &body[..start], &body[start + 4 + 64..]);
    let sum: String = Sha256::digest(body.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let forged = format!("OPENDOT-REPORT 1 {body} sum={}", &sum[..8]);
    let with = |report: &str, cut: bool| StepInput {
        report: Some(report.to_owned()),
        cut,
        ..Default::default()
    };
    assert_eq!(
        code(step(&engine, "forward/fit-1", with(&forged, true))),
        "E_REPORT"
    );
    assert_eq!(
        code(step(&engine, "forward/fit-1", with(&report, false))),
        "E_CONFIRM"
    );
    assert_eq!(
        code(step(&engine, "forward/uboot-b", StepInput::default())),
        "E_STATE"
    );
    step(&engine, "forward/fit-1", with(&report, true)).unwrap();
    assert_eq!(
        code(step(&engine, "forward/fit-2", with(&report, true))),
        "E_REPORT"
    );
    assert!(bench.volume("uboot_b") == bench.original("uboot_b"));
}

#[test]
fn files_with_no_place_too_large_files_and_late_files_are_refused() {
    let bench = stages().from("attach-1");
    let engine = bench.engine().unwrap();
    for role in [
        "../x",
        "package/../../x",
        "package/1.0/evil",
        "public/device.seed",
        "stage/api.key",
        "session.json",
        "",
    ] {
        assert_eq!(code(put(&engine, role, &[0u8; 10])), "E_ARGS", "{role}");
    }
    assert_eq!(code(put(&engine, "uboot", &[0u8; 10])), "E_STATE");
    let fresh = Bench::new();
    let engine = fresh.engine().unwrap();
    assert_eq!(code(put(&engine, "approved", &vec![0u8; 20000])), "E_SIZE");
    assert_eq!(code(put(&engine, "approved", &[])), "E_SIZE");
}

#[test]
fn the_release_can_be_changed_until_the_flash_is_opened() {
    let early = stages().from("attach-1");
    let engine = early.engine().unwrap();
    assert!(engine.snapshot().can_go_back);
    engine
        .act(Action::Back {
            at: "forward/attach-1".into(),
        })
        .unwrap();
    assert_eq!(engine.snapshot().at, "forward/package");
    let late = stages().from("attach-2");
    let engine = late.engine().unwrap();
    assert_eq!(
        code(engine.act(Action::Back {
            at: "forward/attach-2".into()
        })),
        "E_STATE"
    );
}

#[test]
fn a_second_action_at_the_same_time_is_busy_and_wait_sees_changes() {
    let bench = stages().from("attach-1");
    let engine = std::sync::Arc::new(bench.engine().unwrap());
    link(&engine, LinkKind::Serial).unwrap();
    let seen = engine.wait(0, std::time::Duration::from_millis(1));
    let runner = {
        let engine = engine.clone();
        std::thread::spawn(move || step(&engine, "forward/attach-1", StepInput::default()))
    };
    let mut busy = false;
    for _ in 0..200 {
        if engine.snapshot().busy.is_some() {
            busy = true;
            assert_eq!(
                code(step(&engine, "forward/attach-1", StepInput::default())),
                "E_BUSY"
            );
            assert_eq!(code(put(&engine, "uboot", &[1u8; 4])), "E_BUSY");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(busy);
    assert!(engine.wait(seen, std::time::Duration::from_secs(5)) > seen);
    runner.join().unwrap().unwrap();
    assert_eq!(engine.snapshot().at, "forward/cold-a");
}

fn patch_journal(bench: &Bench, change: impl FnOnce(&mut serde_json::Value)) {
    let path = bench.session.join("session.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    change(&mut json);
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
}

#[test]
fn a_uboot_with_a_higher_version_never_unlocks_a_write() {
    let bench = Bench::new();
    fs::copy(bench.base.join("uboot-fuse"), bench.base.join("uboot")).unwrap();
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_PACKAGE");
    assert!(engine.snapshot().at.starts_with("forward/package"));
    drop(engine);
    bench.is_old();
    assert!(!bench.base.join("root/sys/class/ubi/ubi0").exists());
}

#[test]
fn a_uboot_swapped_inside_the_session_is_checked_again_before_its_write() {
    let bench = stages().from("attach-4");
    let fuse = fs::read(bench.base.join("uboot-fuse")).unwrap();
    fs::write(bench.session.join("package/uboot"), &fuse).unwrap();
    let sum = hex_sha(&fuse);
    patch_journal(&bench, |json| {
        let entry = &mut json["files"]["new/uboot"];
        entry["sha256"] = sum.clone().into();
        entry["full"] = sum.clone().into();
    });
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    step(&engine, "forward/attach-4", StepInput::default()).unwrap();
    let result = step(&engine, "forward/uboot-a", StepInput::default());
    assert_eq!(code(result), "E_PACKAGE");
    assert!(bench.volume("uboot_a") == bench.original("uboot_a"));
    assert!(!bench.torn("uboot_a"));
}

fn hex_sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

type Damage = fn(&Bench);

#[test]
fn no_write_happens_before_the_backup_is_complete_and_verified() {
    let damages: [(&str, Damage); 4] = [
        ("one byte changed", |b| {
            flip(&b.session.join("backup/mtd7/0001"), 77)
        }),
        ("a part removed", |b| {
            fs::remove_file(b.session.join("backup/mtd7/0002")).unwrap()
        }),
        ("the manifest removed", |b| {
            fs::remove_file(b.session.join("backup/manifest.json")).unwrap()
        }),
        ("no backup at all", |b| {
            fs::remove_dir_all(b.session.join("backup")).unwrap()
        }),
    ];
    let steps: Vec<(usize, String)> = {
        let plan = Bench::new().plan.clone();
        plan.forward
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                use opendot_flasher::core::plan::StepKind::*;
                matches!(s.kind, Attach | Presave | Provision | Write | Leave)
            })
            .map(|(i, s)| (i, s.id.clone()))
            .collect()
    };
    for (what, damage) in damages {
        let bench = stages().from("attach-1");
        damage(&bench);
        let engine = bench.engine().unwrap();
        link(&engine, LinkKind::Serial).unwrap();
        assert_eq!(
            code(step(&engine, "forward/attach-1", StepInput::default())),
            "E_BACKUP",
            "{what}"
        );
        drop(engine);
        for (index, id) in &steps {
            let case = stages().from("attach-1");
            damage(&case);
            patch_journal(&case, |json| json["position"] = (*index).into());
            let engine = match case.engine() {
                Ok(engine) => engine,
                Err(_) => continue,
            };
            let _ = link(&engine, LinkKind::Serial);
            let result = step(&engine, &format!("forward/{id}"), StepInput::default());
            assert!(
                result.is_err() || id.starts_with("leave"),
                "{what}: {id} was accepted"
            );
            drop(engine);
            assert!(
                !case.base.join("root/sys/class/ubi/ubi0").exists(),
                "{what}: {id} opened the flash"
            );
            case.is_old();
            assert!(case.userdata() == bench.userdata(), "{what}: {id}");
        }
        let case = stages().from("attach-1");
        damage(&case);
        let engine = case.engine().unwrap();
        let _ = link(&engine, LinkKind::Serial);
        let _ = engine.act(Action::Rollback {
            at: engine.snapshot().at,
            input: StepInput {
                phrase: Some("GO BACK".into()),
                ..Default::default()
            },
        });
        drop(engine);
        case.is_old();
        assert!(!case.base.join("root/sys/class/ubi/ubi0").exists());
    }
}

#[test]
fn a_fresh_session_accepts_no_device_changing_step() {
    let bench = Bench::new();
    let engine = bench.engine().unwrap();
    let _ = link(&engine, LinkKind::Serial);
    use opendot_flasher::core::plan::StepKind::*;
    for step_def in bench.plan.forward.iter() {
        if matches!(
            step_def.kind,
            Attach | Presave | Provision | Write | Leave | Dryrun
        ) {
            let result = step(
                &engine,
                &format!("forward/{}", step_def.id),
                StepInput::default(),
            );
            assert_eq!(code(result), "E_STATE", "{}", step_def.id);
        }
    }
    drop(engine);
    bench.is_old();
}

#[test]
fn a_session_file_from_before_the_pairs_goes_on_with_its_single_uboot() {
    let bench = stages().from("attach-4");
    patch_journal(&bench, |json| {
        json["package"].as_object_mut().unwrap().remove("pair");
    });
    let engine = bench.engine().unwrap();
    assert!(!engine.snapshot().pair);
    bench.drive(&engine, Some("fit-1")).unwrap();
    assert_eq!(engine.snapshot().at, "forward/fit-1");
    assert!(bench.volume("uboot_a") != bench.original("uboot_a"));
    assert!(bench.volume("uboot_b") == bench.original("uboot_b"));
}
