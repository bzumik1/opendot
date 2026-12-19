#[path = "guest/net.rs"]
mod net;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

fn sysfs(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("netcheck-{name}"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("class/net")).unwrap();
    root
}

fn interface(root: &Path, name: &str, kind: &str, virtual_dev: bool) {
    let real = if virtual_dev {
        root.join("devices/virtual/net").join(name)
    } else {
        root.join("devices/platform/nic").join(name)
    };
    fs::create_dir_all(&real).unwrap();
    fs::write(real.join("type"), format!("{kind}\n")).unwrap();
    symlink(&real, root.join("class/net").join(name)).unwrap();
}

fn loopback(root: &Path) {
    interface(root, "lo", "772", true);
}

fn refused(root: &Path, needle: &str) {
    let error = net::require_only_loopback(root).unwrap_err();
    assert!(error.contains(needle), "{error}");
}

#[test]
fn loopback_alone_passes() {
    let root = sysfs("pass");
    loopback(&root);
    net::require_only_loopback(&root).unwrap();
}

#[test]
fn missing_sysfs_fails() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("netcheck-absent");
    let _ = fs::remove_dir_all(&root);
    refused(&root, "class/net");
}

#[test]
fn missing_class_directory_fails() {
    let root = sysfs("noclass");
    fs::remove_dir_all(root.join("class")).unwrap();
    refused(&root, "class/net");
}

#[test]
fn no_interface_fails() {
    let root = sysfs("none");
    refused(&root, "not exactly");
}

#[test]
fn extra_interface_fails() {
    let root = sysfs("extra");
    loopback(&root);
    interface(&root, "eth0", "1", false);
    refused(&root, "eth0");
}

#[test]
fn extra_virtual_interface_fails() {
    let root = sysfs("extra-virtual");
    loopback(&root);
    interface(&root, "dummy0", "1", true);
    refused(&root, "dummy0");
}

#[test]
fn another_name_fails() {
    let root = sysfs("renamed");
    interface(&root, "lo1", "772", true);
    refused(&root, "lo1");
}

#[test]
fn wrong_type_fails() {
    let root = sysfs("type");
    interface(&root, "lo", "1", true);
    refused(&root, "type");
}

#[test]
fn missing_type_fails() {
    let root = sysfs("notype");
    loopback(&root);
    fs::remove_file(root.join("devices/virtual/net/lo/type")).unwrap();
    refused(&root, "type");
}

#[test]
fn bus_device_fails() {
    let root = sysfs("bus");
    loopback(&root);
    symlink(
        root.join("devices/virtual/net/lo"),
        root.join("devices/virtual/net/lo/device"),
    )
    .unwrap();
    refused(&root, "bus device");
}

#[test]
fn loopback_type_on_a_physical_device_fails() {
    let root = sysfs("physical");
    interface(&root, "lo", "772", false);
    fs::create_dir_all(root.join("devices/virtual/net/lo")).unwrap();
    refused(&root, "devices/platform");
}

#[test]
fn loopback_outside_virtual_devices_fails() {
    let root = sysfs("novirtual");
    interface(&root, "lo", "772", false);
    refused(&root, "devices/virtual/net/lo");
}
