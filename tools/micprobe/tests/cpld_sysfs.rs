#![cfg(unix)]

use micprobe::cpld::{CpldDevice, CpldOpener, Fault, Model};
use micprobe::cpld_sysfs::{EventNode, SysfsOpener, still_bound};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const REPORT: &str = "v1 model=cpld45575 reg=0xf1 mask=0x20 raw=1 begin_ns=5 end_ns=9 seq=3\n";
const INPUT: EventNode = EventNode {
    major: 13,
    minor: 65,
};

struct Tree(PathBuf);

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cells(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

impl Tree {
    fn new() -> Tree {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("micprobe-sysfs-{}-{n}", std::process::id()));
        let tree = Tree(root);
        tree.write("bus/i2c/drivers/amzn_cpld/bind", b"");
        tree.write("bus/i2c/drivers/other/bind", b"");
        tree.write("bus/spi/uevent", b"");
        tree.write("devices/i2c-4/4-0008/name", b"cpld45575\n");
        tree.write("devices/i2c-4/4-0008/mute_diag", REPORT.as_bytes());
        tree.write("firmware/cpld/phandle", &cells(&[7]));
        tree.link("bus/i2c", "devices/i2c-4/4-0008/subsystem");
        tree.link("bus/i2c/drivers/amzn_cpld", "devices/i2c-4/4-0008/driver");
        tree.link("firmware/cpld", "devices/i2c-4/4-0008/of_node");
        tree.link("devices/i2c-4/4-0008", "bus/i2c/devices/4-0008");
        tree.key("button@3", 1, 248, &[7, 3, 1]);
        tree.key("button@4", 5, 14, &[7, 4, 1]);
        tree.write("devices/keys/input/input1/event1/dev", b"13:65\n");
        tree.link("devices/keys", "devices/keys/input/input1/device");
        tree.link(
            "devices/keys/input/input1",
            "devices/keys/input/input1/event1/device",
        );
        tree.link("firmware/keys", "devices/keys/of_node");
        tree.link("devices/keys/input/input1/event1", "dev/char/13:65");
        tree
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, data: &[u8]) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn link(&self, target: &str, name: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = fs::remove_file(&path);
        symlink(self.path(target), path).unwrap();
    }

    fn key(&self, name: &str, kind: u32, code: u32, gpios: &[u32]) {
        let at = |leaf: &str| format!("firmware/keys/{name}/{leaf}");
        self.write(&at("linux,input-type"), &cells(&[kind]));
        self.write(&at("linux,code"), &cells(&[code]));
        self.write(&at("gpios"), &cells(gpios));
    }

    fn opener(&self) -> SysfsOpener {
        SysfsOpener {
            sys: self.0.clone(),
            device: self.path("bus/i2c/devices/4-0008"),
            input: INPUT,
            is_sysfs: |_| Ok(true),
        }
    }

    fn fault(&self) -> Fault {
        self.opener().open().unwrap().identity().unwrap_err()
    }
}

#[test]
fn the_cpld_is_identified_by_driver_model_and_wiring() {
    let tree = Tree::new();
    let mut dev = tree.opener().open().unwrap();
    let id = dev.identity().unwrap();
    assert_eq!(
        (id.model, id.phandle, id.active_low),
        (Model::Cpld45575, 7, true)
    );
    assert!(Path::new(&id.path).ends_with("devices/i2c-4/4-0008"));
    for _ in 0..2 {
        let mut buf = [0; 256];
        let n = dev.read_report(&mut buf).unwrap();
        assert_eq!(&buf[..n], REPORT.as_bytes());
    }
    tree.write("devices/i2c-4/4-0008/name", b"cpld45165\n");
    tree.key("button@4", 5, 14, &[7, 4, 0]);
    let id = tree.opener().open().unwrap().identity().unwrap();
    assert_eq!((id.model, id.active_low), (Model::Cpld45165, false));
}

#[test]
fn anything_that_is_not_the_wired_cpld_is_refused() {
    type Damage = fn(&Tree);
    let cases: [(Damage, Fault); 9] = [
        (
            |t| t.write("devices/i2c-4/4-0008/name", b"cpld1\n"),
            Fault::UnknownModel,
        ),
        (
            |t| t.link("bus/i2c/drivers/other", "devices/i2c-4/4-0008/driver"),
            Fault::NotTheCpld,
        ),
        (
            |t| t.link("bus/spi", "devices/i2c-4/4-0008/subsystem"),
            Fault::NotTheCpld,
        ),
        (|t| t.key("button@4", 5, 14, &[8, 4, 1]), Fault::NotWired),
        (|t| t.key("button@4", 5, 14, &[7, 6, 1]), Fault::NotWired),
        (|t| t.key("button@4", 5, 14, &[7, 4]), Fault::NotWired),
        (|t| t.key("button@4", 5, 13, &[7, 4, 1]), Fault::NotWired),
        (|t| t.key("button@5", 5, 14, &[7, 4, 1]), Fault::NotWired),
        (
            |t| t.write("firmware/cpld/phandle", &[0, 0, 7]),
            Fault::NotWired,
        ),
    ];
    for (n, (damage, fault)) in cases.into_iter().enumerate() {
        let tree = Tree::new();
        damage(&tree);
        assert_eq!(tree.fault(), fault, "{n}");
    }
}

#[test]
fn a_file_outside_sysfs_or_a_replaced_attribute_is_refused() {
    let tree = Tree::new();
    let mut opener = tree.opener();
    opener.is_sysfs = |_| Ok(false);
    assert_eq!(
        opener.open().unwrap().identity().unwrap_err(),
        Fault::NotSysfs
    );
    let mut dev = tree.opener().open().unwrap();
    let attribute = tree.path("devices/i2c-4/4-0008/mute_diag");
    fs::rename(&attribute, tree.path("old")).unwrap();
    fs::write(&attribute, REPORT).unwrap();
    assert_eq!(dev.identity().unwrap_err(), Fault::Replaced);
}

#[test]
fn a_kernel_without_the_diagnostic_fails_to_open() {
    let tree = Tree::new();
    fs::remove_file(tree.path("devices/i2c-4/4-0008/mute_diag")).unwrap();
    let fault = tree.opener().open().err().unwrap();
    assert_eq!(fault.name(), "open-failed:errno-2");
}

#[test]
fn device_numbers_are_split_as_linux_packs_them() {
    let node = |major, minor| EventNode { major, minor };
    assert_eq!(EventNode::from_rdev(0x0d41), node(13, 65));
    assert_eq!(EventNode::from_rdev(0x10_0d00), node(13, 256));
}

#[test]
fn the_binding_holds_only_for_the_identified_cpld_and_its_wiring() {
    type Change = fn(&Tree);
    let changes: [(Change, &str); 5] = [
        (
            |t| t.key("button@4", 5, 14, &[8, 4, 1]),
            "not-wired-to-input",
        ),
        (|t| t.key("button@4", 5, 14, &[7, 4, 0]), "identity-changed"),
        (
            |t| t.write("devices/i2c-4/4-0008/name", b"cpld45165\n"),
            "identity-changed",
        ),
        (
            |t| fs::remove_file(t.path("dev/char/13:65")).unwrap(),
            "identity-failed:errno-2",
        ),
        (
            |t| fs::remove_file(t.path("devices/i2c-4/4-0008/mute_diag")).unwrap(),
            "open-failed:errno-2",
        ),
    ];
    for (change, why) in changes {
        let tree = Tree::new();
        let known = tree.opener().open().unwrap().identity().unwrap();
        still_bound(&mut tree.opener(), Some(&known)).unwrap();
        assert!(still_bound(&mut tree.opener(), None).is_err());
        change(&tree);
        let refused = still_bound(&mut tree.opener(), Some(&known)).unwrap_err();
        assert_eq!(refused.to_string(), why);
    }
}

#[test]
fn the_irq_fault_count_requires_the_same_bound_diagnostic() {
    use micprobe::cpld::CpldSensor;

    let tree = Tree::new();
    let mut sensor = CpldSensor::new(tree.opener());
    let path = "devices/i2c-4/4-0008/mute_irq_faults";
    assert_eq!(sensor.irq_faults(), None);
    let mut clock = [4, 10].into_iter();
    sensor.read(|| Ok(clock.next().unwrap())).unwrap();
    assert_eq!(sensor.irq_faults(), None);
    for value in [0_u64, 1, 23, u64::MAX] {
        tree.write(path, format!("{value}\n").as_bytes());
        assert_eq!(sensor.irq_faults(), Some(value));
    }
    for value in [
        "",
        "0",
        "00\n",
        "+0\n",
        "-1\n",
        "0\n1\n",
        "18446744073709551616\n",
    ] {
        tree.write(path, value.as_bytes());
        assert_eq!(sensor.irq_faults(), None);
    }
    tree.write("other", b"0\n");
    tree.link("other", path);
    assert_eq!(sensor.irq_faults(), None);
    fs::remove_file(tree.path(path)).unwrap();
    tree.write(path, b"0\n");
    fs::remove_file(tree.path("devices/i2c-4/4-0008/mute_diag")).unwrap();
    tree.write("devices/i2c-4/4-0008/mute_diag", REPORT.as_bytes());
    assert_eq!(sensor.irq_faults(), None);
}

#[test]
fn the_mute_gpio_flag_is_binary_and_separate_from_interrupt_faults() {
    use micprobe::cpld::CpldSensor;
    let tree = Tree::new();
    let mut sensor = CpldSensor::new(tree.opener());
    let path = "devices/i2c-4/4-0008/mute_gpio_fault";
    tree.write("devices/i2c-4/4-0008/mute_irq_faults", b"0\n");
    let mut clock = [4, 10].into_iter();
    sensor.read(|| Ok(clock.next().unwrap())).unwrap();
    assert_eq!(sensor.gpio_fault(), None);
    for (value, expected) in [
        ("0\n", Some(false)),
        ("1\n", Some(true)),
        ("2\n", None),
        ("00\n", None),
        ("0", None),
        ("0\n1\n", None),
    ] {
        tree.write(path, value.as_bytes());
        assert_eq!(sensor.gpio_fault(), expected);
        assert_eq!(sensor.irq_faults(), Some(0));
    }
    tree.write(path, b"0\n");
    tree.link("bus/i2c/drivers/other", "devices/i2c-4/4-0008/driver");
    assert_eq!(sensor.gpio_fault(), None);
}

#[test]
fn faults_on_either_side_of_a_cached_poll_veto_the_same_level() {
    use micprobe::cpld::CpldSensor;
    use micprobe::cpld_sysfs::DriverHealth::{Clear, Fault, Unknown};

    let tree = Tree::new();
    let mut sensor = CpldSensor::new(tree.opener());
    let irq = "devices/i2c-4/4-0008/mute_irq_faults";
    let gpio = "devices/i2c-4/4-0008/mute_gpio_fault";
    tree.write(irq, b"0\n");
    tree.write(gpio, b"0\n");
    assert_eq!(sensor.check_during(|| false), (false, Unknown));
    let mut clock = [4, 10].into_iter();
    sensor.read(|| Ok(clock.next().unwrap())).unwrap();
    for level in [false, true] {
        assert_eq!(sensor.check_during(|| level), (level, Clear));
        for (attribute, bad, expected) in [
            (irq, "2\n", Fault),
            (gpio, "1\n", Fault),
            (gpio, "2\n", Unknown),
            (irq, "00\n", Unknown),
        ] {
            let after = sensor.check_during(|| {
                tree.write(attribute, bad.as_bytes());
                level
            });
            assert_eq!(after, (level, expected));
            let before = sensor.check_during(|| {
                tree.write(attribute, b"0\n");
                level
            });
            assert_eq!(before, (level, expected));
        }
    }
}

#[test]
fn losing_a_health_attribute_or_replacing_the_cpld_during_a_poll_is_unknown() {
    use micprobe::cpld::CpldSensor;
    use micprobe::cpld_sysfs::DriverHealth::Unknown;
    for name in ["mute_gpio_fault", "mute_irq_faults", "mute_diag"] {
        let tree = Tree::new();
        tree.write("devices/i2c-4/4-0008/mute_irq_faults", b"0\n");
        tree.write("devices/i2c-4/4-0008/mute_gpio_fault", b"0\n");
        let mut sensor = CpldSensor::new(tree.opener());
        let mut clock = [4, 10].into_iter();
        sensor.read(|| Ok(clock.next().unwrap())).unwrap();
        let result = sensor.check_during(|| {
            let path = format!("devices/i2c-4/4-0008/{name}");
            fs::remove_file(tree.path(&path)).unwrap();
            if name == "mute_diag" {
                tree.write(&path, REPORT.as_bytes());
            }
            false
        });
        assert_eq!(result, (false, Unknown));
    }
}
