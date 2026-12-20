use std::fs;
use std::process::{Command, Output};

use bootctl::Slot;
use bootctl::approved::{HEADER, MAX_FIT_BYTES, MAX_SYSTEM_BYTES, signed_message, with_signature};
use bootctl::identity::hex;
use ed25519_dalek::Signer;
use sha2::{Digest, Sha256};

use crate::volume::raw_copies;
use crate::{assert_flash_changes, attach_read_only, common, nand};

const LIST: &str = "/run/slot-approved";
const BYTES: &str = "4096";

fn digest(volume: u32) -> [u8; 32] {
    Sha256::digest(nand::pattern(volume, 0, 1)).into()
}

fn signed(fit_bytes: &str, fit: &[u8; 32], system_bytes: &str, system: &[u8; 32]) -> Vec<u8> {
    let text = format!(
        "{HEADER}\nsequence 7\nbuild 1.0 {fit_bytes} {} {system_bytes} {}\n",
        hex(fit),
        hex(system)
    );
    let signature = common::device_key(41).sign(&signed_message(&text));
    with_signature(&text, &signature.to_bytes())
}

pub(super) fn fixture(slot: Slot) -> (String, Vec<u8>) {
    let pin = hex(&common::device_key(41).verifying_key().to_bytes());
    let [fit, system] = [7, 9].map(|id| digest(id + u32::from(slot.index())));
    (pin, signed(BYTES, &fit, BYTES, &system))
}

fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program).args(args).output().unwrap()
}

fn ask(slot: &str, pin: &str, sequence: &str, version: &str) -> Output {
    run(
        "/observe-cannoli",
        &[
            "--cannoli-read-only",
            "--verify-slot",
            slot,
            pin,
            sequence,
            version,
            LIST,
        ],
    )
}

fn accept(slot: &str, pin: &str) {
    let output = ask(slot, pin, "7", "1.0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("verified slot={slot} approval=7 version=1.0 fit_bytes=4096 system_bytes=4096\n")
    );
    assert_flash_changes(0);
}

fn refuse(output: Output, reason: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{reason}: {stderr}");
    assert!(output.stdout.is_empty(), "{reason}");
    assert!(stderr.contains(reason), "expected {reason}: {stderr}");
    assert_flash_changes(0);
}

pub(super) fn check(slot: Slot) {
    let before = raw_copies();
    let (pin, good) = fixture(slot);
    let wrong_pin = hex(&common::device_key(42).verifying_key().to_bytes());
    let name = slot.to_string();
    let other = slot.other().to_string();
    let volumes = [7u32, 9].map(|id| id + u32::from(slot.index()));
    let [fit, system] = volumes.map(digest);

    assert!(!fs::exists(LIST).unwrap());
    fs::write(LIST, &good).unwrap();
    accept(&name, &pin);
    refuse(ask(&other, &pin, "7", "1.0"), "FIT digest mismatch");
    refuse(ask(&name, &wrong_pin, "7", "1.0"), "BadSignature");
    for sequence in ["6", "8"] {
        refuse(
            ask(&name, &pin, sequence, "1.0"),
            "unexpected approval sequence",
        );
    }
    refuse(ask(&name, &pin, "7", "1.1"), "version absent from approval");
    for (slot, pin, sequence, version) in [
        ("c", pin.as_str(), "7", "1.0"),
        (name.as_str(), &pin[..62], "7", "1.0"),
        (name.as_str(), pin.as_str(), "07", "1.0"),
        (name.as_str(), pin.as_str(), "0", "1.0"),
        (name.as_str(), pin.as_str(), "7", "../1.0"),
    ] {
        refuse(ask(slot, pin, sequence, version), "usage:");
    }
    for mode in [
        &["--cannoli-read-only", "--verify-slot"][..],
        &["--verify-slot"],
    ] {
        let args = [mode, &[name.as_str(), pin.as_str(), "7", "1.0", LIST]].concat();
        refuse(run("/observe", &args), "usage:");
    }

    let mut damaged = good.clone();
    let last = damaged.len() - 2;
    damaged[last] = if damaged[last] == b'0' { b'1' } else { b'0' };
    fs::write(LIST, damaged).unwrap();
    refuse(ask(&name, &pin, "7", "1.0"), "BadSignature");
    let altered = String::from_utf8(good.clone())
        .unwrap()
        .replace("\nsequence 7\n", "\nsequence 8\n");
    fs::write(LIST, altered).unwrap();
    refuse(ask(&name, &pin, "8", "1.0"), "BadSignature");

    let [mut bad_fit, mut bad_system] = [fit, system];
    bad_fit[31] ^= 1;
    bad_system[31] ^= 1;
    let long_fit = (MAX_FIT_BYTES + 1).to_string();
    let long_system = (MAX_SYSTEM_BYTES + 4096).to_string();
    for (list, reason) in [
        (
            signed(BYTES, &bad_fit, BYTES, &system),
            "FIT digest mismatch",
        ),
        (
            signed(BYTES, &fit, BYTES, &bad_system),
            "system digest mismatch",
        ),
        (signed("4095", &fit, BYTES, &system), "FIT digest mismatch"),
        (signed("4097", &fit, BYTES, &system), "FIT digest mismatch"),
        (
            signed(BYTES, &fit, "8192", &system),
            "system digest mismatch",
        ),
        (signed("0", &fit, BYTES, &system), "Malformed"),
        (signed(&long_fit, &fit, BYTES, &system), "Malformed"),
        (signed(BYTES, &fit, "0", &system), "Malformed"),
        (signed(BYTES, &fit, "4097", &system), "Malformed"),
        (signed(BYTES, &fit, &long_system, &system), "Malformed"),
    ] {
        fs::write(LIST, list).unwrap();
        refuse(ask(&name, &pin, "7", "1.0"), reason);
    }

    fs::write(LIST, &good).unwrap();
    let blocks = nand::foreign_pebs();
    for id in volumes {
        let (peb, _) = blocks
            .iter()
            .find(|(_, (volume, lnum, _))| (*volume, *lnum) == (id, 0))
            .unwrap();
        nand::ctl(&format!("mark {} 1 127", peb + 13));
        refuse(
            ask(&name, &pin, "7", "1.0"),
            &format!("code: {}", libc::EBADMSG),
        );
        nand::ctl(&format!("mark {} 1 0", peb + 13));
        accept(&name, &pin);
    }
    assert!(before == raw_copies());
    assert_flash_changes(0);

    nand::detach();
    nand::ctl("reg ubi0 2027 0");
    nand::attach();
    nand::settle();
    nand::ctl("logreset");
    refuse(ask(&name, &pin, "7", "1.0"), "/sys/class/mtd/mtd7/flags");
    assert!(before == raw_copies());
    assert_flash_changes(0);
    nand::detach();
    attach_read_only();
    accept(&name, &pin);
    assert!(before == raw_copies());
    assert!(blocks == nand::foreign_pebs());
    assert_flash_changes(0);
    fs::remove_file(LIST).unwrap();
    println!(
        "\nLAB controller slot-check slot={slot} signed=yes damaged=refused writable=refused writes=0"
    );
}
