mod common;
use common::*;
use opendot_flasher::api::Mirror;
use opendot_flasher::core::engine::Engine;
use opendot_flasher::core::store::{Store, digest_source};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES.get_or_init(|| {
        Stages::build(&[
            "backup", "copy", "attach-1", "attach-2", "attach-4", "adopt",
        ])
    })
}

fn flip(path: &Path, at: usize) {
    let mut data = fs::read(path).unwrap();
    data[at] ^= 1;
    fs::write(path, data).unwrap();
}

fn is_open(bench: &Bench) -> bool {
    bench.base.join("root/sys/class/ubi/ubi0").exists()
}

fn contents(bench: &Bench) -> Vec<Vec<u8>> {
    bench
        .plan
        .volumes
        .iter()
        .map(|volume| bench.volume(&volume.name))
        .collect()
}

fn edit(bench: &Bench, change: impl FnOnce(&mut Value)) {
    let path = bench.session.join("session.json");
    let mut json: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    change(&mut json);
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
}

fn at(engine: &Engine) -> String {
    engine.snapshot().at
}

fn go(engine: &Engine, id: &str) -> Outcome<Option<String>> {
    step(engine, &format!("forward/{id}"), StepInput::default())
}

fn serial(engine: &Engine) {
    link(engine, LinkKind::Serial).unwrap();
}

fn pulled(bench: &Bench, id: &str, engine: &Engine) {
    serial(engine);
    let sent = bench.wire().sent;
    bench.wire().drop_after = Some(sent + 400_000);
    assert_eq!(code(go(engine, id)), "E_LINK");
    assert!(is_open(bench));
}

fn open_at(bench: &Bench, folder: &Path) -> Engine {
    Engine::open(
        folder.to_path_buf(),
        None,
        bench.hw.clone(),
        bench.plan.clone(),
        bench.tuning(),
    )
    .unwrap()
}

#[test]
fn a_shell_behind_the_port_that_is_not_the_installer_system_gets_no_write() {
    for known in [true, false] {
        let bench = Bench::new();
        let tool = bench.base.join("root/bin/opendot-flash");
        if !known {
            let mut text = fs::read_to_string(&tool).unwrap();
            text.push_str("\nexit 1\n");
            fs::write(&tool, text).unwrap();
        }
        let before = contents(&bench);
        let engine = bench.engine().unwrap();
        let linked = link(&engine, LinkKind::Serial);
        assert_eq!(linked.is_ok(), known);
        if !known {
            assert_eq!(code(linked), "E_TOOL");
            assert_eq!(engine.snapshot().link, LinkKind::None);
        }
        assert!(!is_open(&bench));
        assert!(contents(&bench) == before);
    }
}

#[test]
fn an_open_flash_of_another_echo_is_refused_in_the_installation() {
    let bench = stages().from("attach-1");
    let engine = bench.engine().unwrap();
    pulled(&bench, "attach-1", &engine);
    drop(engine);
    flip(&bench.base.join("vol/idme_nand"), 700);
    let before = contents(&bench);
    let again = bench.engine().unwrap();
    serial(&again);
    assert_eq!(
        code(step(&again, &at(&again), StepInput::default())),
        "E_DEVICE"
    );
    assert!(contents(&bench) == before);
}

#[test]
fn an_open_flash_of_another_echo_is_refused_on_the_way_back() {
    let bench = stages().from("attach-1");
    let engine = bench.engine().unwrap();
    pulled(&bench, "attach-1", &engine);
    drop(engine);
    flip(&bench.base.join("vol/idme_nand"), 700);
    let before = contents(&bench);
    let again = bench.engine().unwrap();
    assert_eq!(code(bench.go_back(&again)), "E_DEVICE");
    assert!(contents(&bench) == before);
}

#[test]
fn an_open_flash_is_refused_by_a_session_that_never_opened_it() {
    let bench = stages().from("attach-1");
    let engine = bench.engine().unwrap();
    pulled(&bench, "attach-1", &engine);
    drop(engine);
    let fresh = stages().from("attach-1");
    fs::copy(
        fresh.session.join("session.json"),
        bench.session.join("session.json"),
    )
    .unwrap();
    let other = bench.engine().unwrap();
    serial(&other);
    assert_eq!(code(go(&other, "attach-1")), "E_DEVICE");
}

#[test]
fn a_rollback_under_way_is_taken_over_only_by_its_own_session() {
    let bench = stages().from("adopt");
    let engine = bench.engine().unwrap();
    engine
        .act(Action::Rollback {
            at: at(&engine),
            input: StepInput {
                phrase: Some("GO BACK".into()),
                ..Default::default()
            },
        })
        .unwrap();
    serial(&engine);
    let sent = bench.wire().sent;
    bench.wire().drop_after = Some(sent + 3_000_000);
    assert_eq!(
        code(engine.act(Action::Rollback {
            at: "rollback/write".into(),
            input: StepInput::default(),
        })),
        "E_LINK"
    );
    drop(engine);
    edit(&bench, |json| {
        json["mode"] = "forward".into();
        json["rollback"] = Value::Null;
        json["started"] = false.into();
    });
    let idme = bench.base.join("vol/idme_nand");
    flip(&idme, 700);
    let wrong = bench.engine().unwrap();
    assert_eq!(code(link(&wrong, LinkKind::Serial)), "E_DEVICE");
    let shown = wrong.snapshot();
    assert_eq!((shown.mode, shown.link), (Mode::Forward, LinkKind::None));
    drop(wrong);
    flip(&idme, 700);
    let right = bench.engine().unwrap();
    serial(&right);
    let shown = right.snapshot();
    assert_eq!(
        (shown.mode, shown.rollback, shown.started),
        (Mode::Rollback, Some(Back::Write), true)
    );
    bench.go_back(&right).unwrap();
    bench.is_old();
}

#[test]
fn a_changed_old_uboot_stops_the_way_back_before_the_first_write() {
    let bench = stages().from("adopt");
    flip(&bench.session.join("old/uboot_a"), 5000);
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.go_back(&engine)), "E_BACKUP");
    assert!(!is_open(&bench));
    assert!(contents(&bench) == before);
}

#[test]
fn an_unknown_uboot_is_not_written_even_when_the_session_file_names_it() {
    let bench = stages().from("adopt");
    let file = bench.session.join("old/uboot_a");
    let size = fs::read(&file).unwrap().len();
    fs::write(&file, vec![7u8; size]).unwrap();
    let store = Store::open_session(&bench.session).unwrap();
    let source = store.open("old/uboot_a").unwrap().unwrap();
    let room = bench.plan.capacity("uboot_a").unwrap() as u64;
    let forged = digest_source(&*source, room, &mut |_| {}).unwrap();
    drop(source);
    drop(store);
    edit(&bench, |json| {
        let entry = &mut json["files"]["old/uboot_a"];
        entry["sha256"] = forged.sha256.clone().into();
        entry["full"] = forged.full.clone().into();
        entry["bytes"] = forged.bytes.into();
    });
    let before = contents(&bench);
    let engine = bench.engine().unwrap();
    assert_eq!(code(bench.go_back(&engine)), "E_PACKAGE");
    assert!(contents(&bench) == before);
}

#[test]
fn changed_saved_settings_stop_every_later_write() {
    let bench = stages().from("attach-2");
    flip(&bench.session.join("presave/opendot.tar"), 600);
    let engine = bench.engine().unwrap();
    serial(&engine);
    assert_eq!(code(go(&engine, "attach-2")), "E_BACKUP");
    assert!(!is_open(&bench));
}

#[test]
fn the_way_back_can_be_run_again_when_the_old_software_does_not_start() {
    let bench = stages().from("adopt");
    let engine = bench.engine().unwrap();
    engine
        .act(Action::Rollback {
            at: at(&engine),
            input: StepInput {
                phrase: Some("GO BACK".into()),
                ..Default::default()
            },
        })
        .unwrap();
    serial(&engine);
    let rollback = |at: &str, input: StepInput| {
        engine.act(Action::Rollback {
            at: at.to_owned(),
            input,
        })
    };
    rollback("rollback/write", StepInput::default()).unwrap();
    let shown = engine.snapshot();
    assert_eq!(
        (shown.at.as_str(), shown.started),
        ("rollback/check", false)
    );
    rollback(
        "rollback/check",
        StepInput {
            phrase: Some("GO BACK".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(at(&engine), "rollback/write");
    bench.go_back(&engine).unwrap();
    let shown = engine.snapshot();
    assert_eq!(shown.rollback, Some(Back::Done));
    assert_eq!(
        shown
            .verified
            .iter()
            .filter(|line| line.starts_with("Way back: "))
            .count(),
        9
    );
    bench.is_old();
}

fn paired() -> (Bench, PathBuf) {
    let mut bench = stages().from("copy");
    let second = bench.root.join("second");
    bench.second = Some(second.clone());
    {
        let engine = bench.engine().unwrap();
        step(&engine, "forward/copy", StepInput::default()).unwrap();
        bench.drive(&engine, Some("attach-1")).unwrap();
    }
    bench.second = None;
    assert!(equal(&bench, &second, "package/uboot"));
    (bench, second)
}

fn revision(folder: &Path) -> u64 {
    let json: Value =
        serde_json::from_slice(&fs::read(folder.join("session.json")).unwrap()).unwrap();
    json["revision"].as_u64().unwrap()
}

fn equal(bench: &Bench, second: &Path, path: &str) -> bool {
    fs::read(bench.session.join(path)).unwrap() == fs::read(second.join(path)).unwrap()
}

#[test]
fn the_second_folder_alone_brings_the_old_software_back() {
    let mut bench = stages().from("copy");
    let second = bench.root.join("second");
    bench.second = Some(second.clone());
    let last = {
        let engine = bench.engine().unwrap();
        step(&engine, "forward/copy", StepInput::default()).unwrap();
        bench.drive(&engine, None).unwrap();
        at(&engine)
    };
    let alone = open_at(&bench, &second);
    let shown = alone.snapshot();
    assert_eq!(
        (shown.at.as_str(), shown.can_rollback),
        (last.as_str(), true)
    );
    bench.go_back(&alone).unwrap();
    assert_eq!(alone.snapshot().rollback, Some(Back::Done));
    bench.is_old();
}

#[test]
fn a_second_folder_that_is_gone_after_a_reload_stops_the_installation_before_the_flash_is_opened() {
    let (mut bench, second) = paired();
    fs::remove_file(second.join("package/uboot")).unwrap();
    let engine = bench.engine().unwrap();
    assert_eq!(engine.snapshot().mirror, Mirror::Lost);
    serial(&engine);
    assert_eq!(code(go(&engine, "attach-1")), "E_COPY");
    assert!(!is_open(&bench));
    drop(engine);
    bench.second = Some(second.clone());
    let engine = bench.engine().unwrap();
    serial(&engine);
    assert_eq!(engine.snapshot().mirror, Mirror::Kept);
    assert!(equal(&bench, &second, "package/uboot"));
    go(&engine, "attach-1").unwrap();
    for path in ["session.json", "presave/opendot.tar"] {
        assert!(equal(&bench, &second, path), "{path}");
    }
}

#[test]
fn a_second_folder_that_lost_files_gets_them_again_from_the_first() {
    let (mut bench, second) = paired();
    let [gone, cut, old] = ["backup/mtd7/0001", "backup/mtd0/0000", "old/uboot_a"];
    fs::remove_file(second.join(gone)).unwrap();
    let whole = fs::read(second.join(cut)).unwrap();
    fs::write(second.join(cut), &whole[..1000]).unwrap();
    fs::remove_file(second.join(old)).unwrap();
    let sums = "backup/SHA256SUMS";
    let list = fs::read(second.join(sums)).unwrap();
    fs::write(second.join(sums), &list[..100]).unwrap();
    bench.second = Some(second.clone());
    let engine = bench.engine().unwrap();
    assert_eq!(engine.snapshot().mirror, Mirror::Kept);
    for path in [gone, cut, old, sums] {
        assert!(equal(&bench, &second, path), "{path}");
    }
    let log = engine.snapshot().log.join("\n");
    assert!(log.contains("3 files were missing"), "{log}");
}

#[test]
fn a_second_folder_that_lost_a_file_the_first_has_no_whole_copy_of_is_not_taken() {
    let (mut bench, second) = paired();
    fs::remove_file(second.join("backup/mtd7/0001")).unwrap();
    flip(&bench.session.join("backup/mtd7/0001"), 900);
    bench.second = Some(second.clone());
    let engine = bench.engine().unwrap();
    assert_eq!(engine.snapshot().mirror, Mirror::Lost);
    assert!(!second.join("backup/mtd7/0001").exists());
}

#[test]
fn a_second_folder_is_taken_up_again_by_itself_when_the_program_starts_with_it() {
    let (mut bench, second) = paired();
    fs::remove_file(second.join("package/uboot")).unwrap();
    bench.second = Some(second.clone());
    let engine = bench.engine().unwrap();
    assert_eq!(engine.snapshot().mirror, Mirror::Kept);
    assert!(equal(&bench, &second, "package/uboot"));
}

#[test]
fn a_second_folder_can_be_given_up_in_words() {
    let (bench, second) = paired();
    let before = revision(&second);
    let engine = bench.engine().unwrap();
    serial(&engine);
    step(
        &engine,
        "forward/attach-1",
        StepInput {
            phrase: Some("ONE COPY".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let shown = engine.snapshot();
    assert_eq!(
        (shown.at.as_str(), shown.mirror),
        ("forward/cold-a", Mirror::None)
    );
    assert_eq!(revision(&second), before);
}

#[test]
fn a_second_folder_can_be_given_up_without_a_connection_and_without_a_step() {
    let (bench, second) = paired();
    let before = revision(&second);
    let engine = bench.engine().unwrap();
    let decline = |at: &str, phrase: &str| {
        engine.act(Action::Decline {
            at: at.to_owned(),
            phrase: phrase.to_owned(),
        })
    };
    assert_eq!(code(decline("forward/attach-1", "one copy")), "E_CONFIRM");
    assert_eq!(code(decline("forward/copy", "ONE COPY")), "E_STATE");
    assert_eq!(engine.snapshot().mirror, Mirror::Lost);
    decline("forward/attach-1", "ONE COPY").unwrap();
    let shown = engine.snapshot();
    assert_eq!(
        (shown.at.as_str(), shown.mirror, shown.link),
        ("forward/attach-1", Mirror::None, LinkKind::None)
    );
    assert!(!shown.can_rollback);
    assert_eq!(code(decline("forward/attach-1", "ONE COPY")), "E_STATE");
    assert_eq!(revision(&second), before);
    assert!(!is_open(&bench));
}

#[test]
fn a_second_folder_that_belongs_to_something_else_is_never_written() {
    let (mut bench, second) = paired();
    let file = second.join("session.json");
    let own = fs::read_to_string(&file).unwrap();
    let journal: Value = serde_json::from_str(&own).unwrap();
    let manifest = second.join("backup/manifest.json");
    let list = fs::read_to_string(&manifest).unwrap();
    bench.second = Some(second.clone());
    let refused = || {
        let engine = bench.engine().unwrap();
        let before = fs::read_to_string(&file).unwrap();
        assert_eq!(engine.snapshot().mirror, Mirror::Lost);
        serial(&engine);
        assert_eq!(code(go(&engine, "attach-1")), "E_COPY");
        engine.act(Action::Unlink).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
    };
    let mut other = journal.clone();
    other["nonce"] = "f".repeat(16).into();
    fs::write(&file, serde_json::to_vec(&other).unwrap()).unwrap();
    refused();
    let mut ahead = journal.clone();
    ahead["revision"] = (journal["revision"].as_u64().unwrap() + 1000).into();
    fs::write(&file, serde_json::to_vec(&ahead).unwrap()).unwrap();
    refused();
    fs::write(&file, &own).unwrap();
    let mut changed: Value = serde_json::from_str(&list).unwrap();
    changed["parts"][0]["sha256"] = "0".repeat(64).into();
    fs::write(&manifest, serde_json::to_vec(&changed).unwrap()).unwrap();
    refused();
}

#[test]
fn another_session_in_the_second_folder_is_refused_before_the_first_copy() {
    let (_first, second) = paired();
    let mut bench = Bench::new();
    {
        let engine = bench.engine().unwrap();
        bench.drive(&engine, Some("copy")).unwrap();
    }
    bench.second = Some(second.clone());
    let before = fs::read_to_string(second.join("session.json")).unwrap();
    let engine = bench.engine().unwrap();
    assert_eq!(code(go(&engine, "copy")), "E_COPY");
    assert_eq!(
        fs::read_to_string(second.join("session.json")).unwrap(),
        before
    );
}

#[test]
fn a_second_folder_that_fails_while_the_settings_are_saved_stops_the_keys_not_the_saving() {
    let (mut bench, second) = paired();
    fs::write(second.join("presave"), b"in the way").unwrap();
    bench.second = Some(second.clone());
    let before = bench.userdata();
    let engine = bench.engine().unwrap();
    serial(&engine);
    assert_eq!(code(go(&engine, "attach-1")), "E_COPY");
    let shown = engine.snapshot();
    assert_eq!(
        (shown.at.as_str(), shown.mirror),
        ("forward/provision", Mirror::Lost)
    );
    assert!(bench.userdata() == before);
    step(
        &engine,
        "forward/provision",
        StepInput {
            phrase: Some("ONE COPY".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(at(&engine), "forward/cold-a");
}

#[test]
fn the_second_folder_is_not_needed_for_the_way_back() {
    let (mut bench, second) = paired();
    bench.second = Some(second);
    {
        let engine = bench.engine().unwrap();
        bench.drive(&engine, Some("cold-a")).unwrap();
    }
    bench.second = None;
    let engine = bench.engine().unwrap();
    assert_eq!(engine.snapshot().mirror, Mirror::Lost);
    bench.go_back(&engine).unwrap();
    bench.is_old();
}

#[test]
fn every_save_of_the_session_file_counts_one_up() {
    let bench = stages().from("backup");
    let first = revision(&bench.session);
    let engine = bench.engine().unwrap();
    serial(&engine);
    go(&engine, "backup").unwrap();
    assert!(revision(&bench.session) > first);
}

fn manifest(bench: &Bench) -> Value {
    serde_json::from_slice(&fs::read(bench.session.join("backup/manifest.json")).unwrap()).unwrap()
}

#[test]
fn a_repeated_backup_that_began_on_another_echo_takes_nothing_over_from_it() {
    let bench = stages().from("backup");
    let engine = bench.engine().unwrap();
    serial(&engine);
    let sent = bench.wire().sent;
    bench.wire().drop_after = Some(sent + 3000);
    assert_eq!(code(go(&engine, "backup")), "E_LINK");
    let first = manifest(&bench)["parts"][0].clone();
    let flash = bench
        .base
        .join(format!("root/dev/mtd{}", first["mtd"].as_u64().unwrap()));
    let mut data = fs::read(&flash).unwrap();
    data[100..300].fill(0x5a);
    fs::write(&flash, data).unwrap();
    bench.power();
    serial(&engine);
    go(&engine, "backup").unwrap();
    let parts = manifest(&bench)["parts"].clone();
    let boots: std::collections::BTreeSet<String> = parts
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["boot"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(boots.len(), 1);
    assert_ne!(parts[0]["boot"], first["boot"]);
    assert_ne!(parts[0]["sha256"], first["sha256"]);
}

#[test]
fn a_repeated_backup_of_another_echo_leaves_the_first_backup_alone() {
    let bench = stages().from("attach-1");
    let peb = {
        let json: Value =
            serde_json::from_slice(&fs::read(bench.session.join("session.json")).unwrap()).unwrap();
        json["idmePeb"].as_u64().unwrap() as usize
    };
    bench.power();
    let engine = bench.engine().unwrap();
    serial(&engine);
    assert_eq!(code(go(&engine, "attach-1")), "E_AGAIN");
    let part = bench.session.join("backup/mtd7/0000");
    let before = fs::read(&part).unwrap();
    let flash = bench.base.join("root/dev/mtd7");
    let mut data = fs::read(&flash).unwrap();
    data[peb * 278_528 + 5000..peb * 278_528 + 9000].fill(0x33);
    fs::write(&flash, data).unwrap();
    assert_eq!(code(go(&engine, "backup")), "E_DEVICE");
    assert!(fs::read(&part).unwrap() == before);
    assert_eq!(at(&engine), "forward/backup");
}

#[test]
fn one_copy_is_accepted_while_a_second_folder_that_cannot_be_written_is_chosen() {
    let mut bench = stages().from("copy");
    let second = bench.root.join("second");
    fs::create_dir_all(&second).unwrap();
    fs::write(second.join("backup"), b"in the way").unwrap();
    bench.second = Some(second);
    let engine = bench.engine().unwrap();
    assert!(go(&engine, "copy").is_err());
    step(
        &engine,
        "forward/copy",
        StepInput {
            phrase: Some("ONE COPY".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(engine.snapshot().mirror, Mirror::None);
    assert_ne!(at(&engine), "forward/copy");
}

#[test]
fn a_restart_helper_that_the_plan_does_not_know_is_not_offered() {
    let bench = stages().from("attach-2");
    fs::create_dir_all(bench.session.join("helper")).unwrap();
    fs::write(bench.session.join("helper/reboot_arg"), b"not the helper").unwrap();
    let engine = bench.engine().unwrap();
    assert!(engine.snapshot().helper.is_empty());
}

struct FullDisk {
    hw: Arc<Hw>,
    folder: PathBuf,
    armed: Arc<AtomicBool>,
    when: fn(&Path, &[u8]) -> bool,
}

struct FullDiskPort {
    port: Box<dyn Port>,
    folder: PathBuf,
    armed: Arc<AtomicBool>,
    when: fn(&Path, &[u8]) -> bool,
}

fn holds(data: &[u8], words: &[u8]) -> bool {
    data.windows(words.len()).any(|part| part == words)
}

fn writable(folder: &Path, yes: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if yes { 0o700 } else { 0o500 };
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
}

impl Port for FullDiskPort {
    fn send(&mut self, data: &[u8]) -> std::io::Result<()> {
        if self.armed.load(Ordering::SeqCst) && (self.when)(&self.folder, data) {
            writable(&self.folder, false);
        }
        self.port.send(data)
    }

    fn receive(&mut self, buffer: &mut [u8], limit: Duration) -> std::io::Result<usize> {
        self.port.receive(buffer, limit)
    }
}

impl Hardware for FullDisk {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        Ok(Box::new(FullDiskPort {
            port: self.hw.serial()?,
            folder: self.folder.clone(),
            armed: self.armed.clone(),
            when: self.when,
        }))
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        self.hw.usb()
    }
}

#[test]
fn the_keys_are_not_written_while_the_session_file_cannot_be_saved() {
    let bench = stages().from("attach-1");
    let before = bench.userdata();
    let armed = Arc::new(AtomicBool::new(true));
    let engine = Engine::open(
        bench.session.clone(),
        None,
        Arc::new(FullDisk {
            hw: bench.hw.clone(),
            folder: bench.session.clone(),
            armed: armed.clone(),
            when: |_, data| holds(data, b"stage/api.key"),
        }),
        bench.plan.clone(),
        bench.tuning(),
    )
    .unwrap();
    serial(&engine);
    assert!(go(&engine, "attach-1").is_err());
    for _ in 0..2 {
        assert_eq!(at(&engine), "forward/provision");
        assert!(go(&engine, "provision").is_err());
        assert!(!engine.snapshot().started);
        assert_eq!(bench.session_json()["provision"], "no");
        assert_eq!(bench.userdata(), before);
    }
    armed.store(false, Ordering::SeqCst);
    writable(&bench.session, true);
    go(&engine, "provision").unwrap();
    assert_eq!(at(&engine), "forward/cold-a");
}

#[test]
fn a_second_folder_stays_out_of_date_when_a_later_save_of_the_new_backup_fails() {
    let (mut bench, second) = paired();
    bench.second = Some(second.clone());
    let armed = Arc::new(AtomicBool::new(true));
    let engine = Engine::open(
        bench.session.clone(),
        Some(second),
        Arc::new(FullDisk {
            hw: bench.hw.clone(),
            folder: bench.session.clone(),
            armed: armed.clone(),
            when: |folder, data| {
                let saved = fs::read(folder.join("session.json")).unwrap();
                holds(data, b" rm chunk") && holds(&saved, b"\"copy\": null")
            },
        }),
        bench.plan.clone(),
        bench.tuning(),
    )
    .unwrap();
    bench.power();
    serial(&engine);
    assert_eq!(code(go(&engine, "attach-1")), "E_AGAIN");
    assert_eq!(engine.snapshot().mirror, Mirror::Kept);
    let flash = bench.base.join(format!(
        "root/dev/mtd{}",
        manifest(&bench)["parts"][0]["mtd"].as_u64().unwrap()
    ));
    flip(&flash, 100);
    assert!(go(&engine, "backup").is_err());
    assert_eq!(engine.snapshot().mirror, Mirror::None);
    assert_eq!(bench.session_json()["copy"], Value::Null);
    armed.store(false, Ordering::SeqCst);
    writable(&bench.session, true);
    go(&engine, "backup").unwrap();
    assert_eq!(engine.snapshot().mirror, Mirror::None);
}

struct Defect;

impl Hardware for Defect {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        panic!("a defect of the program")
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        panic!("a defect of the program")
    }
}

#[test]
fn after_a_defect_the_program_does_nothing_more() {
    let bench = Bench::new();
    let engine = Engine::open(
        bench.session.clone(),
        None,
        Arc::new(Defect),
        bench.plan.clone(),
        bench.tuning(),
    )
    .unwrap();
    assert_eq!(code(link(&engine, LinkKind::Serial)), "E_UNEXPECTED");
    let shown = engine.snapshot();
    assert!(shown.busy.is_none());
    assert_eq!(shown.error.unwrap().code, "E_UNEXPECTED");
    let confirm = StepInput {
        confirm: vec!["unit".into()],
        ..Default::default()
    };
    assert_eq!(
        code(step(&engine, "forward/preflight", confirm)),
        "E_UNEXPECTED"
    );
}

#[test]
fn a_page_with_uncorrectable_bits_is_noted_in_the_backup() {
    let bench = Bench::new();
    bench.faults("{\"ecc\":[[0,4096]]}");
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("extract")).unwrap();
    assert_eq!(
        manifest(&bench)["parts"][0]["ecc"],
        serde_json::json!([4096])
    );
}
