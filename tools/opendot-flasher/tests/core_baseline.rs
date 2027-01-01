mod common;
mod copies;

use common::*;
use copies::{Change, Kind, TABLE, copy, unname};
use opendot_flasher::api::{Action, Back, Backend, LinkKind, Outcome, Stamped, StepInput};
use opendot_flasher::core::backup::part_path;
use opendot_flasher::core::bl2::First;
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::engine::Engine;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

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

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES.get_or_init(|| Stages::build(&["attach-1", "attach-4"]))
}

fn swap(bench: &Bench) {
    let path = bench.base.join("vol/misc");
    let mut misc = fs::read(&path).unwrap();
    misc[0x365..0x367].copy_from_slice(&[0x8e, 0x8f]);
    fs::write(&path, misc).unwrap();
}

fn change(path: &Path, edit: impl FnOnce(&mut Value)) {
    let mut value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    edit(&mut value);
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn older(bench: &Bench, begins: First) {
    if begins == First::B {
        let ubi = bench.plan.device.ubi_mtd as u64;
        let record = bench.original("misc")[0x340..0x368].to_vec();
        let mut count = 0;
        change(&bench.session.join("backup/manifest.json"), |manifest| {
            for part in manifest["parts"].as_array_mut().unwrap() {
                if part["mtd"].as_u64() != Some(ubi) {
                    continue;
                }
                let index = part["index"].as_u64().unwrap() as u32;
                let path = bench.session.join(part_path(ubi as u32, index));
                let mut data = fs::read(&path).unwrap();
                let Some(at) = data.windows(record.len()).position(|own| own == record) else {
                    continue;
                };
                count += 1;
                data[at + 0x25..at + 0x27].copy_from_slice(&[0x8e, 0x8f]);
                fs::write(&path, &data).unwrap();
                part["sha256"] = sha(&data).into();
            }
        });
        assert_eq!(count, 1);
        swap(bench);
    }
    change(&bench.session.join("session.json"), |journal| {
        let journal = journal.as_object_mut().unwrap();
        journal.remove("first").unwrap();
        journal.remove("barred").unwrap();
        journal["volumes"]["misc"] = sha(&bench.volume("misc")).into();
    });
}

#[test]
fn a_session_of_an_older_version_gets_the_choice_from_its_backup() {
    let bench = stages().from("attach-1");
    older(&bench, First::A);
    let engine = bench.engine().unwrap();
    assert_eq!(engine.snapshot().first, None);
    bench.drive(&engine, Some("cold-a")).unwrap();
    let now = engine.snapshot();
    assert_eq!((now.first, now.barred), (Some(First::A), false));
}

#[test]
fn a_session_of_an_older_version_that_begins_with_copy_b_opens_no_flash() {
    let bench = stages().from("attach-1");
    older(&bench, First::B);
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    for _ in 0..2 {
        assert_eq!(code(bench.drive(&engine, None)), "E_BL2");
    }
    let now = engine.snapshot();
    assert_eq!(now.at, "forward/attach-1");
    assert_eq!((now.first, now.barred), (Some(First::B), false));
    assert!(!now.can_rollback);
    assert_eq!(contents(&bench), before);
}

#[test]
fn a_session_of_an_older_version_that_has_written_goes_only_back() {
    let bench = stages().from("attach-4");
    older(&bench, First::B);
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_COPY_B");
    drop(engine);
    let again = bench.engine().unwrap();
    let now = again.snapshot();
    assert_eq!(now.at, "forward/attach-4");
    assert!(now.barred && now.can_rollback);
    assert_eq!(code(bench.drive(&again, None)), "E_COPY_B");
    for name in ["uboot_a", "uboot_b"] {
        assert_eq!(bench.volume(name), bench.original(name));
    }
    bench.go_back(&again).unwrap();
    assert_eq!(again.snapshot().rollback, Some(Back::Done));
    for name in &bench.plan.writable {
        assert!(bench.volume(name) == bench.original(name), "{name}");
    }
}

#[test]
fn misc_that_changed_stops_also_the_repeat_of_a_write_that_was_cut_off() {
    let bench = stages().from("attach-4");
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("uboot-a")).unwrap();
    bench.faults("{\"tear\":{\"volume\":\"uboot_a\"}}");
    assert_eq!(
        code(step(&engine, "forward/uboot-a", StepInput::default())),
        "E_LINK"
    );
    drop(engine);
    swap(&bench);
    let again = bench.engine().unwrap();
    let stop = bench.drive(&again, None).unwrap_err();
    assert_eq!(stop.code, "E_FLASHSTATE");
    assert!(stop.text.contains("keep the power on"), "{stop}");
    let now = again.snapshot();
    assert_eq!(now.at, "forward/uboot-a");
    assert!(now.started && now.can_rollback);
    assert!(bench.torn("uboot_a"));
    assert_eq!(bench.volume("uboot_b"), bench.original("uboot_b"));
}

#[test]
fn an_image_that_is_no_known_flasher_does_not_replace_the_one_of_the_session() {
    let bench = stages().from("attach-1");
    let path = bench.session.join("flasher.itb");
    let before = b"the image of the session";
    fs::write(&path, before).unwrap();
    let engine = bench.engine().unwrap();
    assert_eq!(code(put(&engine, "flasher", &[0; 4096])), "E_PACKAGE");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(engine.snapshot().flasher);
}

fn newer_copy(bench: &Bench, flash: &mut [u8], name: &str) {
    let id = bench
        .plan
        .volumes
        .iter()
        .find(|volume| volume.name == name)
        .map_or(TABLE, |volume| volume.id);
    copy(flash, id, Kind::DamagedHeader, Change::LastByte);
}

fn sent(bench: &Bench) -> String {
    String::from_utf8_lossy(&bench.wire().log).into_owned()
}

fn refused_before_the_attach(name: &str) {
    let bench = Bench::new();
    let path = bench.base.join("root/dev/mtd7");
    let mut flash = fs::read(&path).unwrap();
    newer_copy(&bench, &mut flash, name);
    fs::write(&path, flash).unwrap();
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    let stop = bench.drive(&engine, None).unwrap_err();
    assert_eq!(stop.code, "E_UNCERTAIN", "{stop}");
    assert!(stop.text.contains(&format!("what {name} holds")), "{stop}");
    let now = engine.snapshot();
    assert_eq!(now.at, "forward/extract");
    assert!(!now.can_rollback);
    assert!(sent(&bench).contains(" nand "));
    assert!(!sent(&bench).contains("flash attach"));
    assert_eq!(contents(&bench), before);
    assert!(!bench.session.join("old").exists());
}

#[test]
fn a_doubled_written_volume_stops_expert_mode_before_the_attach() {
    refused_before_the_attach("boot_a");
}

#[test]
fn a_doubled_boot_record_stops_expert_mode_before_the_attach() {
    refused_before_the_attach("misc");
}

#[test]
fn a_doubled_identity_stops_expert_mode_before_the_attach() {
    refused_before_the_attach("idme_nand");
}

#[test]
fn a_doubled_volume_table_stops_expert_mode_before_the_attach() {
    refused_before_the_attach("volume-table");
}

#[test]
fn data_without_a_volume_header_stops_expert_mode_before_the_attach() {
    let bench = Bench::new();
    let path = bench.base.join("root/dev/mtd7");
    let mut flash = fs::read(&path).unwrap();
    let id = bench
        .plan
        .volumes
        .iter()
        .find(|volume| volume.name == "system_a")
        .map_or(TABLE, |volume| volume.id);
    unname(&mut flash, id);
    fs::write(&path, flash).unwrap();
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    let stop = bench.drive(&engine, None).unwrap_err();
    assert_eq!(stop.code, "E_UNCERTAIN", "{stop}");
    assert!(stop.text.contains("(unnamed-data)"), "{stop}");
    assert!(!stop.text.contains("may help"), "{stop}");
    assert_eq!(engine.snapshot().at, "forward/extract");
    assert!(!engine.snapshot().can_rollback);
    assert!(!sent(&bench).contains("flash attach"));
    assert_eq!(contents(&bench), before);
    assert!(!bench.session.join("old").exists());
}

fn saved_before_the_check(bench: &Bench, name: &str) {
    let ubi = bench.plan.device.ubi_mtd as u64;
    change(&bench.session.join("backup/manifest.json"), |manifest| {
        let parts: Vec<&mut Value> = manifest["parts"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .filter(|part| part["mtd"].as_u64() == Some(ubi))
            .collect();
        let paths: Vec<_> = parts
            .iter()
            .map(|part| {
                let index = part["index"].as_u64().unwrap() as u32;
                bench.session.join(part_path(ubi as u32, index))
            })
            .collect();
        let pieces: Vec<Vec<u8>> = paths.iter().map(|path| fs::read(path).unwrap()).collect();
        let mut flash = pieces.concat();
        newer_copy(bench, &mut flash, name);
        let mut at = 0;
        for ((part, path), piece) in parts.into_iter().zip(paths).zip(pieces) {
            let data = &flash[at..at + piece.len()];
            fs::write(path, data).unwrap();
            part["sha256"] = sha(data).into();
            at += piece.len();
        }
    });
}

fn does_not_attach(marked: bool) {
    let bench = stages().from("attach-1");
    saved_before_the_check(&bench, "boot_a");
    change(&bench.session.join("session.json"), |journal| {
        journal["attached"] = marked.into();
    });
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    assert_eq!(engine.snapshot().can_rollback, marked);
    for _ in 0..2 {
        let stop = bench.drive(&engine, None).unwrap_err();
        assert_eq!(stop.code, "E_UNCERTAIN", "{stop}");
        assert!(stop.text.contains("what boot_a holds"), "{stop}");
    }
    let now = engine.snapshot();
    assert_eq!(now.at, "forward/attach-1");
    assert!(!now.can_rollback);
    assert!(!sent(&bench).contains("flash attach"));
    assert_eq!(contents(&bench), before);
    bench.power();
    assert_eq!(code(bench.drive(&engine, None)), "E_AGAIN");
    bench.drive(&engine, Some("cold-a")).unwrap();
    assert_eq!(engine.snapshot().at, "forward/cold-a");
    assert!(sent(&bench).contains("flash attach"));
}

#[test]
fn a_session_saved_before_this_check_does_not_attach() {
    does_not_attach(false);
}

#[test]
fn a_session_marked_as_attached_with_a_closed_flash_does_not_attach() {
    does_not_attach(true);
}

fn is_open(bench: &Bench) -> bool {
    bench.base.join("root/sys/class/ubi/ubi0").exists()
}

fn cut_while_open(bench: &Bench) {
    let last = bench.plan.volumes.last().unwrap().id;
    bench.wire().drop_when = Some(bench.base.join(format!("root/dev/ubi0_{last}")));
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    let result = step(&engine, "forward/attach-1", StepInput::default());
    assert_eq!(code(result), "E_LINK");
    assert!(is_open(bench));
    assert_eq!(engine.snapshot().at, "forward/attach-1");
}

#[test]
fn a_flash_opened_before_the_cable_was_lost_is_closed_when_the_backup_is_not_certain() {
    let bench = stages().from("attach-1");
    let before = contents(&bench);
    cut_while_open(&bench);
    saved_before_the_check(&bench, "boot_a");
    let engine = bench.engine().unwrap();
    assert!(engine.snapshot().can_rollback);
    for _ in 0..2 {
        assert_eq!(code(bench.drive(&engine, None)), "E_UNCERTAIN");
        assert_eq!(engine.snapshot().at, "forward/attach-1");
        assert!(!engine.snapshot().can_rollback);
        assert!(!is_open(&bench));
    }
    assert_eq!(contents(&bench), before);
    bench.power();
    assert_eq!(code(bench.drive(&engine, None)), "E_AGAIN");
    bench.drive(&engine, Some("cold-a")).unwrap();
    assert_eq!(engine.snapshot().at, "forward/cold-a");
}

#[test]
fn a_flash_opened_before_the_cable_was_lost_is_used_on_when_the_backup_is_certain() {
    let bench = stages().from("attach-1");
    cut_while_open(&bench);
    assert!(!sent(&bench).contains("flash detach"));
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("cold-a")).unwrap();
    assert_eq!(sent(&bench).matches("flash detach").count(), 1);
    assert_eq!(engine.snapshot().at, "forward/cold-a");
    assert!(engine.snapshot().can_rollback);
}

#[test]
fn a_session_that_has_attached_goes_on_and_can_go_back() {
    let bench = stages().from("attach-4");
    saved_before_the_check(&bench, "boot_a");
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("leave-4")).unwrap();
    assert!(sent(&bench).contains("flash attach"));
    bench.power();
    link(&engine, LinkKind::Serial).unwrap();
    bench.go_back(&engine).unwrap();
    assert_eq!(engine.snapshot().rollback, Some(Back::Done));
    for name in &bench.plan.writable {
        assert!(bench.volume(name) == bench.original(name), "{name}");
    }
}

fn ask_for_the_way_back(engine: &Engine) -> Outcome<Option<String>> {
    engine.act(Action::Rollback {
        at: engine.snapshot().at,
        input: StepInput {
            phrase: Some("GO BACK".into()),
            ..Default::default()
        },
    })
}

fn journal_is(bench: &Bench, fields: &[(&str, Value)]) {
    change(&bench.session.join("session.json"), |journal| {
        for (name, value) in fields {
            journal[*name] = value.clone();
        }
    });
}

fn no_way_back_was_written(bench: &Bench, before: &[Vec<u8>]) {
    assert!(!sent(bench).contains("flash rollback"));
    assert!(!sent(bench).contains("flash write"));
    assert_eq!(contents(bench), before);
}

#[test]
fn a_way_back_from_an_uncertain_backup_is_refused_before_it_begins() {
    let bench = stages().from("attach-1");
    saved_before_the_check(&bench, "boot_a");
    journal_is(&bench, &[("attached", true.into())]);
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    assert_eq!(code(ask_for_the_way_back(&engine)), "E_UNCERTAIN");
    let now = engine.snapshot();
    assert_eq!((now.at.as_str(), now.rollback), ("forward/attach-1", None));
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(code(ask_for_the_way_back(&engine)), "E_UNCERTAIN");
    let now = engine.snapshot();
    assert_eq!((now.at.as_str(), now.rollback), ("forward/attach-1", None));
    assert!(!now.can_rollback);
    no_way_back_was_written(&bench, &before);
}

#[test]
fn a_way_back_saved_before_its_first_write_is_judged_too() {
    let bench = stages().from("attach-1");
    saved_before_the_check(&bench, "boot_a");
    journal_is(
        &bench,
        &[
            ("attached", true.into()),
            ("mode", "rollback".into()),
            ("rollback", "write".into()),
        ],
    );
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    assert_eq!(engine.snapshot().at, "rollback/write");
    assert_eq!(code(bench.go_back(&engine)), "E_UNCERTAIN");
    let now = engine.snapshot();
    assert_eq!((now.at.as_str(), now.rollback), ("forward/attach-1", None));
    assert!(!now.can_rollback);
    assert!(!sent(&bench).contains("flash attach"));
    no_way_back_was_written(&bench, &before);
}

#[test]
fn a_way_back_with_an_open_flash_closes_it_when_the_backup_is_not_certain() {
    let bench = stages().from("attach-1");
    let before = contents(&bench);
    cut_while_open(&bench);
    saved_before_the_check(&bench, "boot_a");
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(code(ask_for_the_way_back(&engine)), "E_UNCERTAIN");
    assert!(!is_open(&bench));
    assert!(!engine.snapshot().can_rollback);
    no_way_back_was_written(&bench, &before);
}

#[test]
fn a_flash_that_could_not_be_closed_gives_no_way_back_either() {
    let bench = stages().from("attach-1");
    let before = contents(&bench);
    cut_while_open(&bench);
    saved_before_the_check(&bench, "boot_a");
    bench.faults("{\"detach\":true}");
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_FLASH");
    assert!(is_open(&bench));
    assert!(engine.snapshot().can_rollback);
    assert_eq!(code(ask_for_the_way_back(&engine)), "E_UNCERTAIN");
    assert!(!is_open(&bench));
    assert!(!engine.snapshot().can_rollback);
    no_way_back_was_written(&bench, &before);
}

#[test]
fn a_way_back_from_a_certain_backup_still_works_at_the_first_attach() {
    let bench = stages().from("attach-1");
    cut_while_open(&bench);
    let engine = bench.engine().unwrap();
    bench.go_back(&engine).unwrap();
    assert_eq!(engine.snapshot().rollback, Some(Back::Done));
    for name in &bench.plan.writable {
        assert!(bench.volume(name) == bench.original(name), "{name}");
    }
}

#[test]
fn a_way_back_that_has_begun_to_write_is_finished() {
    let bench = stages().from("attach-1");
    cut_while_open(&bench);
    let engine = bench.engine().unwrap();
    bench.faults("{\"tear\":{\"volume\":\"cache\"}}");
    assert_eq!(code(bench.go_back(&engine)), "E_LINK");
    drop(engine);
    assert!(bench.torn("cache"));
    saved_before_the_check(&bench, "boot_a");
    let again = bench.engine().unwrap();
    assert_eq!(again.snapshot().at, "rollback/write");
    bench.go_back(&again).unwrap();
    assert_eq!(again.snapshot().rollback, Some(Back::Done));
    assert!(!bench.torn("cache"));
    for name in &bench.plan.writable {
        assert!(bench.volume(name) == bench.original(name), "{name}");
    }
}

#[test]
fn a_way_back_that_is_repeated_after_its_writes_is_not_judged_again() {
    let bench = stages().from("attach-1");
    cut_while_open(&bench);
    let engine = bench.engine().unwrap();
    ask_for_the_way_back(&engine).unwrap();
    link(&engine, LinkKind::Serial).unwrap();
    engine
        .act(Action::Rollback {
            at: engine.snapshot().at,
            input: StepInput::default(),
        })
        .unwrap();
    drop(engine);
    assert!(!is_open(&bench));
    saved_before_the_check(&bench, "boot_a");
    let again = bench.engine().unwrap();
    assert_eq!(again.snapshot().at, "rollback/check");
    ask_for_the_way_back(&again).unwrap();
    bench.go_back(&again).unwrap();
    assert_eq!(again.snapshot().rollback, Some(Back::Done));
}

#[test]
fn an_uncertain_backup_does_not_bar_the_session() {
    let bench = stages().from("attach-1");
    older(&bench, First::B);
    saved_before_the_check(&bench, "boot_a");
    journal_is(&bench, &[("attached", true.into())]);
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_UNCERTAIN");
    let now = engine.snapshot();
    assert!(!now.barred && !now.can_rollback);
}

#[test]
fn a_barred_session_is_free_again_when_its_backup_is_not_certain() {
    let bench = stages().from("attach-1");
    saved_before_the_check(&bench, "boot_a");
    journal_is(
        &bench,
        &[("attached", true.into()), ("barred", true.into())],
    );
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.drive(&engine, None)), "E_COPY_B");
    link(&engine, LinkKind::Serial).unwrap();
    assert_eq!(code(ask_for_the_way_back(&engine)), "E_UNCERTAIN");
    assert!(!engine.snapshot().barred);
    assert_eq!(code(bench.drive(&engine, None)), "E_UNCERTAIN");
}

#[test]
fn an_uncertain_identity_is_not_told_as_another_echo_when_the_flash_is_open() {
    let bench = stages().from("attach-1");
    let before = contents(&bench);
    cut_while_open(&bench);
    saved_before_the_check(&bench, "idme_nand");
    change(&bench.session.join("session.json"), |journal| {
        journal["volumes"]["idme_nand"] = "0".repeat(64).into();
    });
    let engine = bench.engine().unwrap();
    let stop = bench.drive(&engine, None).unwrap_err();
    assert_eq!(stop.code, "E_UNCERTAIN", "{stop}");
    assert!(!sent(&bench).contains("flash detach"));
    assert_eq!(code(ask_for_the_way_back(&engine)), "E_UNCERTAIN");
    no_way_back_was_written(&bench, &before);
}
