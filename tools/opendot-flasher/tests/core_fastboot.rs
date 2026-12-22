mod common;
use common::*;
use std::fs;
use std::sync::OnceLock;

fn stages() -> &'static Stages {
    static STAGES: OnceLock<Stages> = OnceLock::new();
    STAGES.get_or_init(|| Stages::build(&["backup"]))
}

#[test]
fn a_second_folder_is_filled_and_checked() {
    let mut bench = stages().from("backup");
    bench.second = Some(bench.root.join("second"));
    let engine = bench.engine().unwrap();
    bench.drive(&engine, Some("copy")).unwrap();
    step(&engine, "forward/copy", StepInput::default()).unwrap();
    let list = |dir: std::path::PathBuf| {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(
        list(bench.root.join("second/backup")),
        list(bench.session.join("backup"))
    );
}

#[test]
fn the_flasher_is_loaded_only_as_the_known_file_and_only_into_a_fresh_uboot() {
    let bench = Bench::new();
    let engine = bench.engine().unwrap();
    link(&engine, LinkKind::Fastboot).unwrap();
    assert_eq!(code(engine.act(Action::Boot)), "E_FILE");
    let image = fs::read(bench.base.join("flasher.itb")).unwrap();
    let mut wrong = image.clone();
    wrong[9000] ^= 1;
    put(&engine, "flasher", &wrong).unwrap();
    assert_eq!(code(engine.act(Action::Boot)), "E_PACKAGE");
    assert!(bench.usb().lock().unwrap().image.is_empty());
    put(&engine, "flasher", &image).unwrap();
    engine.act(Action::Boot).unwrap();
    assert!(bench.usb().lock().unwrap().booted);
    assert!(bench.usb().lock().unwrap().image_bytes() == image);
    let used = bench.new_usb();
    used.lock()
        .unwrap()
        .vars
        .insert("opendot-ab".into(), "rec=1".into());
    link(&engine, LinkKind::Fastboot).unwrap();
    assert_eq!(code(engine.act(Action::Boot)), "E_POWER");
    let dropped = bench.new_usb();
    dropped.lock().unwrap().drop_at = Some(100000);
    link(&engine, LinkKind::Fastboot).unwrap();
    assert!(engine.act(Action::Boot).is_err());
    assert!(!dropped.lock().unwrap().booted);
}

fn refused(name: &str, value: &str) {
    let bench = Bench::new();
    bench
        .usb()
        .lock()
        .unwrap()
        .vars
        .insert(name.to_owned(), value.to_owned());
    let engine = bench.engine().unwrap();
    assert_eq!(code(link(&engine, LinkKind::Fastboot)), "E_DEVICE");
    assert!(
        bench
            .usb()
            .lock()
            .unwrap()
            .commands
            .iter()
            .all(|line| line.starts_with("getvar:"))
    );
}

#[test]
fn a_device_with_another_product_is_refused() {
    refused("product", "other");
}

#[test]
fn a_device_with_another_build_is_refused() {
    refused("opendot-build", "phase1");
}

#[test]
fn a_device_with_another_el_is_refused() {
    refused("opendot-el", "2");
}
