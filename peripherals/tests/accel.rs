mod common;

use common::Sysfs;
use opendot_peripherals::{
    Error,
    accel::{self, MountMatrix, SAMPLING_FREQUENCY, Sensor},
    files::Tree,
};
use std::{fs, os::unix::fs::PermissionsExt};

struct Spec {
    raw: [&'static str; 3],
    scale: [&'static str; 3],
    scale_available: &'static str,
    frequency: &'static str,
    frequency_available: &'static str,
    matrix: &'static str,
}

impl Default for Spec {
    fn default() -> Self {
        Spec {
            raw: ["0", "0", "1000"],
            scale: ["0.009806"; 3],
            scale_available: "0.009806 0.019613 0.039226 0.117679",
            frequency: "1",
            frequency_available: "1 10 25 50 100 200 400",
            matrix: "1, 0, 0; 0, 1, 0; 0, 0, 1",
        }
    }
}

fn iio(sysfs: &Sysfs, number: u32, name: &str) -> String {
    let device = format!("iio:device{number}");
    sysfs.put(&format!("bus/iio/devices/{device}/name"), name);
    device
}

fn sensor(sysfs: &Sysfs, number: u32, name: &str, spec: &Spec) -> String {
    let device = iio(sysfs, number, name);
    let base = format!("bus/iio/devices/{device}");
    for (i, axis) in ["x", "y", "z"].into_iter().enumerate() {
        sysfs.put(&format!("{base}/in_accel_{axis}_raw"), spec.raw[i]);
        sysfs.put(&format!("{base}/in_accel_{axis}_scale"), spec.scale[i]);
    }
    sysfs.put(
        &format!("{base}/in_accel_scale_available"),
        spec.scale_available,
    );
    sysfs.put(&format!("{base}/sampling_frequency"), spec.frequency);
    sysfs.put(
        &format!("{base}/sampling_frequency_available"),
        spec.frequency_available,
    );
    sysfs.put(&format!("{base}/mount_matrix"), spec.matrix);
    device
}

fn client(sysfs: &Sysfs, address: &str, name: &str, bound: bool) {
    let base = format!("bus/i2c/devices/{address}");
    sysfs.put(&format!("{base}/name"), name);
    if bound {
        sysfs.link(&format!("{base}/driver"), "bus/i2c/drivers/some-driver");
    }
}

fn frequency_path(device: &str) -> String {
    format!("bus/iio/devices/{device}/sampling_frequency")
}

fn close(got: [f64; 3], want: [f64; 3]) {
    for (got, want) in got.iter().zip(want) {
        assert!((got - want).abs() < 1e-9, "{got:?} vs {want:?}");
    }
}

#[test]
fn reads_both_chips_on_any_device_number() {
    for (number, name) in [(0, "lis2dh12_accel"), (7, "lis2dw12"), (31, "lis2dw12")] {
        let sysfs = Sysfs::new();
        iio(&sysfs, 0, "tsl2540");
        iio(&sysfs, 1, "other");
        let device = sensor(
            &sysfs,
            number + 2,
            name,
            &Spec {
                raw: ["100", "-200", "1000"],
                ..Spec::default()
            },
        );
        let tree = sysfs.tree();
        let found = accel::discover(&tree).unwrap();
        assert_eq!(found.device, device);
        assert_eq!(found.name, name);
        let opened = Sensor::open(&tree).unwrap();
        assert_eq!(opened.found, found);
        assert_eq!(opened.settings.scale_micro, 9806);
        assert_eq!(opened.settings.sampling_frequency, 100);
        assert!((opened.settings.scale() - 0.009806).abs() < 1e-12);
        close(opened.read(&tree).unwrap(), [0.9806, -1.9612, 9.806]);
    }
}

#[test]
fn rotation_matrix_is_applied_row_major() {
    let sysfs = Sysfs::new();
    sensor(
        &sysfs,
        0,
        "lis2dh12_accel",
        &Spec {
            raw: ["1000", "0", "0"],
            scale: ["0.010000"; 3],
            scale_available: "0.010000",
            matrix: "0, -1, 0; 1, 0, 0; 0, 0, 1",
            ..Spec::default()
        },
    );
    let tree = sysfs.tree();
    let opened = Sensor::open(&tree).unwrap();
    close(opened.read(&tree).unwrap(), [0.0, 10.0, 0.0]);
}

#[test]
fn raw_range_bounds_are_inclusive() {
    for (raw, valid) in [
        ("2047", true),
        ("-2048", true),
        ("2048", false),
        ("-2049", false),
    ] {
        let sysfs = Sysfs::new();
        sensor(
            &sysfs,
            0,
            "lis2dw12",
            &Spec {
                raw: [raw, "0", "0"],
                ..Spec::default()
            },
        );
        let tree = sysfs.tree();
        let opened = Sensor::open(&tree).unwrap();
        assert_eq!(opened.read(&tree).is_ok(), valid, "{raw}");
    }
}

#[test]
fn bad_raw_values_are_rejected() {
    for raw in ["2048", "-2049", "32768", "garbage", "", "1.5"] {
        let sysfs = Sysfs::new();
        sensor(
            &sysfs,
            0,
            "lis2dw12",
            &Spec {
                raw: ["0", raw, "0"],
                ..Spec::default()
            },
        );
        let tree = sysfs.tree();
        let opened = Sensor::open(&tree).unwrap();
        match opened.read(&tree) {
            Err(Error::Invalid(place, _)) => assert!(place.ends_with("in_accel_y_raw"), "{place}"),
            other => panic!("{raw:?}: {other:?}"),
        }
    }
}

#[test]
fn a_missing_raw_file_is_an_error() {
    let sysfs = Sysfs::new();
    sensor(&sysfs, 0, "lis2dw12", &Spec::default());
    let tree = sysfs.tree();
    let opened = Sensor::open(&tree).unwrap();
    sysfs.remove("bus/iio/devices/iio:device0/in_accel_z_raw");
    assert!(matches!(opened.read(&tree), Err(Error::Io(..))));
}

fn bad_settings() -> Vec<Spec> {
    vec![
        Spec {
            scale: ["0.001234"; 3],
            ..Spec::default()
        },
        Spec {
            scale: ["0.000000"; 3],
            scale_available: "0.000000",
            ..Spec::default()
        },
        Spec {
            scale: ["0.009806", "0.019613", "0.009806"],
            ..Spec::default()
        },
        Spec {
            scale: ["0.0098"; 3],
            scale_available: "0.0098",
            ..Spec::default()
        },
        Spec {
            frequency: "3",
            ..Spec::default()
        },
        Spec {
            frequency: "0",
            frequency_available: "0 1",
            ..Spec::default()
        },
        Spec {
            frequency: "fast",
            ..Spec::default()
        },
        Spec {
            matrix: "1, 0, 0; 0, 1, 0",
            ..Spec::default()
        },
        Spec {
            matrix: "1, 0, 0; 0, NaN, 0; 0, 0, 1",
            ..Spec::default()
        },
        Spec {
            matrix: "1, 1, 0; 0, 1, 0; 0, 0, 1",
            ..Spec::default()
        },
        Spec {
            matrix: "1, 0, 0; 0, 1, 0; 0, 0, -1",
            ..Spec::default()
        },
    ]
}

#[test]
fn bad_settings_are_rejected() {
    for (i, spec) in bad_settings().iter().enumerate() {
        let sysfs = Sysfs::new();
        let device = sensor(&sysfs, 0, "lis2dh12_accel", spec);
        assert!(
            matches!(
                accel::settings(&sysfs.tree(), &device),
                Err(Error::Invalid(..))
            ),
            "case {i}"
        );
    }
}

#[test]
fn open_refuses_bad_scale_and_matrix() {
    for (i, spec) in bad_settings().iter().enumerate() {
        if matches!(i, 4 | 6) {
            continue;
        }
        let sysfs = Sysfs::new();
        sensor(&sysfs, 0, "lis2dh12_accel", spec);
        assert!(
            matches!(Sensor::open(&sysfs.tree()), Err(Error::Invalid(..))),
            "case {i}"
        );
    }
}

#[test]
fn matrix_parsing_values() {
    let m =
        MountMatrix::parse("0.000000, 1.000000, 0.000000; -1.000000, 0.000000, 0.000000; 0, 0, 1")
            .unwrap();
    assert_eq!(m.apply([1.0, 0.0, 0.0]), [0.0, -1.0, 0.0]);
    assert_eq!(m.apply([0.0, 1.0, 0.0]), [1.0, 0.0, 0.0]);
}

#[test]
fn missing_class_and_missing_sensor_are_absent() {
    let sysfs = Sysfs::new();
    assert!(matches!(Sensor::open(&sysfs.tree()), Err(Error::Absent(_))));
    assert!(matches!(
        accel::discover(&sysfs.tree()),
        Err(Error::Absent(_))
    ));
    iio(&sysfs, 0, "tsl2540");
    assert!(matches!(Sensor::open(&sysfs.tree()), Err(Error::Absent(_))));
    client(&sysfs, "1-0029", "tsl2540", true);
    assert!(matches!(
        accel::discover(&sysfs.tree()),
        Err(Error::Absent(_))
    ));
}

#[test]
fn bound_client_without_iio_device_is_absent_unbound_client_is_unbound() {
    let sysfs = Sysfs::new();
    client(&sysfs, "1-0019", "lis2dh12-accel", true);
    assert!(matches!(
        accel::discover(&sysfs.tree()),
        Err(Error::Absent(_))
    ));
    assert!(matches!(Sensor::open(&sysfs.tree()), Err(Error::Absent(_))));
    for name in ["lis2dh12-accel", "lis2dh12_accel", "lis2dw12"] {
        let sysfs = Sysfs::new();
        client(&sysfs, "1-0019", name, false);
        match accel::discover(&sysfs.tree()) {
            Err(Error::Unbound(_, client)) => assert_eq!(client, "1-0019"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            Sensor::open(&sysfs.tree()),
            Err(Error::Unbound(..))
        ));
    }
}

#[test]
fn two_sensors_are_ambiguous() {
    let sysfs = Sysfs::new();
    sensor(&sysfs, 0, "lis2dh12_accel", &Spec::default());
    sensor(&sysfs, 1, "lis2dw12", &Spec::default());
    match accel::discover(&sysfs.tree()) {
        Err(Error::Ambiguous(_, found)) => assert_eq!(found, ["iio:device0", "iio:device1"]),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        Sensor::open(&sysfs.tree()),
        Err(Error::Ambiguous(..))
    ));
    assert_eq!(sysfs.get(&frequency_path("iio:device0")), "1\n");
}

#[test]
fn open_writes_one_hundred_when_the_frequency_was_one() {
    let sysfs = Sysfs::new();
    let device = sensor(&sysfs, 0, "lis2dh12_accel", &Spec::default());
    assert_eq!(sysfs.get(&frequency_path(&device)), "1\n");
    let opened = Sensor::open(&sysfs.tree()).unwrap();
    assert_eq!(SAMPLING_FREQUENCY, "100");
    assert_eq!(sysfs.get(&frequency_path(&device)), "100");
    assert_eq!(opened.settings.sampling_frequency, 100);
    assert!(opened.check(&sysfs.tree()).is_ok());
}

#[test]
fn open_does_not_write_when_the_frequency_is_already_right() {
    let sysfs = Sysfs::new();
    let device = sensor(
        &sysfs,
        0,
        "lis2dw12",
        &Spec {
            frequency: "100",
            ..Spec::default()
        },
    );
    let path = sysfs.0.join(frequency_path(&device));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    let opened = Sensor::open(&sysfs.tree()).unwrap();
    assert_eq!(sysfs.get(&frequency_path(&device)), "100\n");
    assert_eq!(opened.settings.sampling_frequency, 100);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn open_sets_other_frequencies_to_one_hundred() {
    for frequency in ["10", "25", "400", "3"] {
        let sysfs = Sysfs::new();
        let device = sensor(
            &sysfs,
            0,
            "lis2dw12",
            &Spec {
                frequency,
                ..Spec::default()
            },
        );
        let opened = Sensor::open(&sysfs.tree()).unwrap();
        assert_eq!(opened.settings.sampling_frequency, 100, "{frequency}");
        assert_eq!(sysfs.get(&frequency_path(&device)).trim(), "100");
    }
}

#[test]
fn a_frequency_that_is_not_offered_is_an_error() {
    for available in ["1 10 25 50 200 400", "", "1000", "0 1"] {
        let sysfs = Sysfs::new();
        sensor(
            &sysfs,
            0,
            "lis2dw12",
            &Spec {
                frequency_available: available,
                ..Spec::default()
            },
        );
        match Sensor::open(&sysfs.tree()) {
            Err(Error::Invalid(place, _)) => {
                assert!(place.ends_with("sampling_frequency"), "{place}")
            }
            other => panic!("{available:?}: {:?}", other.err()),
        }
    }
}

#[test]
fn a_missing_frequency_file_is_an_error() {
    let sysfs = Sysfs::new();
    let device = sensor(&sysfs, 0, "lis2dw12", &Spec::default());
    sysfs.remove(&frequency_path(&device));
    assert!(matches!(Sensor::open(&sysfs.tree()), Err(Error::Io(..))));
    let sysfs = Sysfs::new();
    let device = sensor(&sysfs, 0, "lis2dw12", &Spec::default());
    sysfs.remove(&format!(
        "bus/iio/devices/{device}/sampling_frequency_available"
    ));
    assert!(matches!(Sensor::open(&sysfs.tree()), Err(Error::Io(..))));
}

#[test]
fn a_frequency_that_cannot_be_written_is_an_error() {
    let sysfs = Sysfs::new();
    let device = sensor(&sysfs, 0, "lis2dw12", &Spec::default());
    let path = sysfs.0.join(frequency_path(&device));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(matches!(Sensor::open(&sysfs.tree()), Err(Error::Io(..))));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
}

fn opened(sysfs: &Sysfs) -> (Tree, Sensor) {
    let tree = sysfs.tree();
    let opened = Sensor::open(&tree).unwrap();
    (tree, opened)
}

#[test]
fn check_fails_when_the_frequency_changed() {
    let sysfs = Sysfs::new();
    let device = sensor(&sysfs, 0, "lis2dh12_accel", &Spec::default());
    let (tree, opened) = opened(&sysfs);
    assert!(opened.check(&tree).is_ok());
    sysfs.put(&frequency_path(&device), "10");
    assert!(matches!(opened.check(&tree), Err(Error::Changed(_))));
    sysfs.put(&frequency_path(&device), "3");
    assert!(matches!(opened.check(&tree), Err(Error::Invalid(..))));
    sysfs.remove(&frequency_path(&device));
    assert!(matches!(opened.check(&tree), Err(Error::Io(..))));
    sysfs.put(&frequency_path(&device), "100");
    assert!(opened.check(&tree).is_ok());
}

#[test]
fn check_fails_when_the_scale_changed() {
    let sysfs = Sysfs::new();
    let device = sensor(&sysfs, 0, "lis2dh12_accel", &Spec::default());
    let (tree, opened) = opened(&sysfs);
    for axis in ["x", "y", "z"] {
        sysfs.put(
            &format!("bus/iio/devices/{device}/in_accel_{axis}_scale"),
            "0.019613",
        );
    }
    assert!(matches!(opened.check(&tree), Err(Error::Changed(_))));
    sysfs.put(
        &format!("bus/iio/devices/{device}/in_accel_y_scale"),
        "0.009806",
    );
    assert!(matches!(opened.check(&tree), Err(Error::Invalid(..))));
    for axis in ["x", "z"] {
        sysfs.put(
            &format!("bus/iio/devices/{device}/in_accel_{axis}_scale"),
            "0.009806",
        );
    }
    assert!(opened.check(&tree).is_ok());
}

#[test]
fn check_fails_when_the_name_changed() {
    let sysfs = Sysfs::new();
    let device = sensor(&sysfs, 0, "lis2dh12_accel", &Spec::default());
    let (tree, opened) = opened(&sysfs);
    sysfs.put(&format!("bus/iio/devices/{device}/name"), "lis2dw12");
    assert!(matches!(opened.check(&tree), Err(Error::Changed(_))));
    sysfs.put(&format!("bus/iio/devices/{device}/name"), "lis2dh12_accel");
    assert!(opened.check(&tree).is_ok());
}

#[test]
fn check_fails_when_the_matrix_changed_or_the_device_vanished() {
    let sysfs = Sysfs::new();
    let device = sensor(&sysfs, 0, "lis2dh12_accel", &Spec::default());
    let (tree, opened) = opened(&sysfs);
    sysfs.put(
        &format!("bus/iio/devices/{device}/mount_matrix"),
        "0, -1, 0; 1, 0, 0; 0, 0, 1",
    );
    assert!(matches!(opened.check(&tree), Err(Error::Changed(_))));
    sysfs.remove(&format!("bus/iio/devices/{device}"));
    assert!(matches!(opened.check(&tree), Err(Error::Io(..))));
    assert!(matches!(opened.read(&tree), Err(Error::Io(..))));
}
