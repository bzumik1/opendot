mod common;
use common::*;
use opendot_flasher::core::package::{Uboot, UbootSums, check_uboot};
use opendot_flasher::core::plan::Plan;
use opendot_flasher::core::store::Store;
use opendot_flasher::core::uboot::{inspect_new_pair, inspect_pair, inspect_single, inspect_uboot};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn fixtures() -> &'static Path {
    static FILES: OnceLock<PathBuf> = OnceLock::new();
    FILES.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("uboot-fixtures");
        let _ = fs::remove_dir_all(&dir);
        let mut make = Command::new("python3");
        make.args([DEVICE, "fixtures"]).arg(&dir);
        if let Some(kit) = std::env::var_os("OPENDOT_KIT_DIR") {
            make.arg(kit);
        }
        assert!(make.status().unwrap().success());
        dir
    })
}

fn read(name: &str) -> Vec<u8> {
    fs::read(fixtures().join(name)).unwrap()
}

fn index() -> serde_json::Value {
    serde_json::from_slice(&read("index.json")).unwrap()
}

#[test]
fn takes_every_good_file() {
    let plan = Plan::shipped();
    let index = index();
    let names = index["good"].as_array().unwrap();
    assert!(names.len() > 5);
    for name in names {
        let name = name.as_str().unwrap();
        let data = read(name);
        let stamp = inspect_uboot(&plan, &data).unwrap_or_else(|stop| panic!("{name}: {stop:?}"));
        let single = inspect_single(&plan, &data);
        if name.contains("plain") || name.contains("kit-new") {
            assert!(stamp.is_none(), "{name}");
            single.unwrap();
        } else {
            assert!(name.ends_with(stamp.unwrap().slot.letter()), "{name}");
            let stop = single.unwrap_err();
            assert!(stop.text.contains("one half of a stamped pair"), "{name}");
        }
    }
}

#[test]
fn refuses_every_bad_file_with_its_reason() {
    let plan = Plan::shipped();
    let index = index();
    let bad = index["bad"].as_object().unwrap();
    assert!(bad.len() > 20);
    for (name, reason) in bad {
        let stop = inspect_uboot(&plan, &read(name))
            .err()
            .unwrap_or_else(|| panic!("{name} was taken"));
        assert_eq!(stop.code, "E_PACKAGE", "{name}");
        assert!(
            stop.text.contains(reason.as_str().unwrap()),
            "{name}: {} has no {reason}",
            stop.text
        );
    }
}

#[test]
fn takes_only_true_pairs() {
    let plan = Plan::shipped();
    let index = index();
    for entry in index["pairs"].as_array().unwrap() {
        let [a, b] = [0, 1].map(|at| entry[at].as_str().unwrap());
        let result = inspect_pair(&plan, &read(a), &read(b));
        assert_eq!(result.is_ok(), entry[2].as_bool().unwrap(), "{a} with {b}");
        if let Ok((first, second)) = result {
            assert_ne!(first.id, second.id);
        }
        let new = inspect_new_pair(&plan, &read(a), &read(b));
        let wanted = entry[2].as_bool().unwrap() && !a.contains("installed");
        assert_eq!(new.is_ok(), wanted, "{a} with {b} as a new release");
    }
}

#[test]
fn a_new_pair_that_names_another_os_is_refused() {
    let files: &[(&str, &str)] = &[("uboot_a", "installed-a"), ("uboot_b", "installed-b")];
    let stop = choose(files, ["", "installed-a", "installed-b"]).unwrap_err();
    assert_eq!(stop.code, "E_PACKAGE");
    assert!(stop.text.contains("do not name linux"), "{}", stop.text);
}

fn choose(files: &[(&str, &str)], sums: [&str; 3]) -> Outcome<Uboot> {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "opendot-choice-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("package")).unwrap();
    for (role, name) in files {
        fs::write(dir.join("package").join(role), read(name)).unwrap();
    }
    let [single, a, b] = sums.map(|name| match name {
        "" => String::new(),
        name => opendot_flasher::core::bytes::sha(&read(name)),
    });
    let store = Store::open_session(&dir).unwrap();
    let result = check_uboot(&Plan::shipped(), &store, &UbootSums { single, a, b });
    drop(store);
    let _ = fs::remove_dir_all(&dir);
    result
}

const ALL: &[(&str, &str)] = &[
    ("uboot", "plain"),
    ("uboot_a", "pair-a"),
    ("uboot_b", "pair-b"),
];

#[test]
fn one_file_or_a_pair_is_chosen_by_the_sums() {
    assert!(matches!(
        choose(ALL, ["plain", "", ""]),
        Ok(Uboot::Single(_))
    ));
    let Ok(Uboot::Pair(halves)) = choose(ALL, ["", "pair-a", "pair-b"]) else {
        panic!()
    };
    assert_ne!(halves.a.id, halves.b.id);
}

#[test]
fn a_mixture_half_a_pair_exchanged_files_and_a_wrong_sum_are_refused() {
    let halves: &[(&str, &str)] = &[("uboot_a", "pair-a")];
    let crossed: &[(&str, &str)] = &[("uboot_a", "pair-b"), ("uboot_b", "pair-a")];
    let single: &[(&str, &str)] = &[("uboot", "pair-a")];
    let other: &[(&str, &str)] = &[("uboot_a", "pair-a"), ("uboot_b", "other-b")];
    for (files, sums, text) in [
        (ALL, ["plain", "pair-a", "pair-b"], "not both"),
        (ALL, ["", "pair-a", ""], "both U-Boot files"),
        (ALL, ["", "", "pair-b"], "both U-Boot files"),
        (ALL, ["", "", ""], "SHA-256 that you entered"),
        (
            ALL,
            ["", "pair-b", "pair-a"],
            "copy A does not have the SHA-256",
        ),
        (halves, ["", "pair-a", "pair-b"], "copy B is missing"),
        (crossed, ["", "pair-b", "pair-a"], "stamped for copy B"),
        (single, ["pair-a", "", ""], "one half of a stamped pair"),
        (other, ["", "pair-a", "other-b"], "no pair"),
    ] {
        let stop = choose(files, sums).err().unwrap();
        assert_eq!(stop.code, "E_PACKAGE");
        assert!(stop.text.contains(text), "{text}: {}", stop.text);
    }
}
