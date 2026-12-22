#![cfg(target_os = "linux")]

mod common;

use common::program;
use improv_ble::{backend::only, gate::Panel, sys};
use std::{
    env,
    fs::{self, File},
    io::ErrorKind,
    process::Output,
};

fn run(args: &[&str]) -> Output {
    let binary = env!("CARGO_BIN_EXE_opendot-improv-ble");
    program(binary).args(args).output().unwrap()
}

#[test]
fn version_and_unknown_arguments() {
    let output = run(&["--version"]);
    assert!(output.status.success());
    let expected = format!("opendot-improv-ble {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(output.stdout, expected.as_bytes());
    for args in [&["--help"][..], &["--managed", "--check-store"], &[""]] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
}

#[test]
fn a_host_without_the_echo_store_is_refused_without_details() {
    for args in [&[][..], &["--managed"], &["--check-store"]] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(1));
        let text = String::from_utf8(output.stderr).unwrap();
        let kind = text.strip_prefix("opendot-improv-ble: unavailable, ");
        let kind = kind.and_then(|kind| kind.strip_suffix('\n')).unwrap();
        assert!(!kind.is_empty() && !kind.contains(['/', '\n']));
    }
}

#[test]
fn exactly_one_controller_is_required() {
    assert_eq!(only(&[3]).unwrap(), 3);
    assert_eq!(only(&[]).unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(only(&[0, 1]).unwrap_err().kind(), ErrorKind::InvalidData);
}

#[test]
fn an_owned_button_device_is_refused() {
    let path = env::temp_dir().join(format!("improv-ble-panel-{}", std::process::id()));
    let owner = File::create_new(&path).unwrap();
    owner.lock().unwrap();
    let refused = Panel::claim(&path).err().unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(refused.kind(), ErrorKind::WouldBlock);
}

#[test]
fn termination_is_remembered_and_the_clock_moves_forward() {
    let before = sys::monotonic();
    assert!(!sys::stop_requested());
    sys::catch_termination().unwrap();
    let pid = std::process::id().to_string();
    let status = std::process::Command::new("sh")
        .args(["-c", "kill -TERM \"$0\"", &pid])
        .status()
        .unwrap();
    assert!(status.success());
    while !sys::stop_requested() {
        std::thread::yield_now();
    }
    assert!(sys::monotonic() > before);
}
