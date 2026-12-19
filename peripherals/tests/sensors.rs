mod common;

use common::{Faulty, Swapping, Sysfs};
use opendot_peripherals::{Error, light, thermal};
use std::cell::Cell;

#[test]
fn finds_the_light_sensor_by_name() {
    for index in [0, 1] {
        let sysfs = Sysfs::new();
        sysfs.put(
            &format!("bus/iio/devices/iio:device{}/name", 1 - index),
            "mt8519-auxadc",
        );
        sysfs.light(index);
        let light = light::read(&sysfs.tree()).unwrap();
        assert!(light.device.ends_with(&format!("iio:device{index}")));
        assert_eq!((light.visible_raw, light.infrared_raw), (321, 45));
        assert_eq!(light.settings.calibscale, 256);
        assert_eq!(light.settings.integration_us, 721_000);
        assert!(!light.at_register_limit());
    }
}

#[test]
fn refuses_no_sensor_and_two_sensors() {
    let sysfs = Sysfs::new();
    assert!(matches!(light::read(&sysfs.tree()), Err(Error::Absent(_))));
    sysfs.put("bus/iio/devices/iio:device0/name", "mt8519-auxadc");
    assert!(matches!(light::read(&sysfs.tree()), Err(Error::Absent(_))));
    sysfs.light(1);
    sysfs.light(2);
    assert!(matches!(
        light::read(&sysfs.tree()),
        Err(Error::Ambiguous(..))
    ));
}

#[test]
fn marks_the_register_limit() {
    let sysfs = Sysfs::new();
    sysfs.light(1);
    sysfs.put("bus/iio/devices/iio:device1/in_intensity1_raw", "65535");
    assert!(light::read(&sysfs.tree()).unwrap().at_register_limit());
}

#[test]
fn refuses_unexpected_light_values() {
    for (attribute, value) in [
        ("in_intensity0_raw", "65536"),
        ("in_intensity0_raw", "-1"),
        ("in_intensity1_raw", "x"),
        ("in_intensity_calibscale", "3"),
        ("in_intensity_calibscale_available", ""),
        ("in_intensity_integration_time", "0.722000"),
        ("in_intensity_integration_time", "0.003500"),
        ("in_intensity_integration_time", "0.7"),
        ("in_intensity_integration_time_available", "0.003 0.721"),
    ] {
        let sysfs = Sysfs::new();
        sysfs.light(1);
        sysfs.put(&format!("bus/iio/devices/iio:device1/{attribute}"), value);
        assert!(
            matches!(light::read(&sysfs.tree()), Err(Error::Invalid(..))),
            "{attribute} {value}"
        );
    }
}

#[test]
fn refuses_a_reading_across_a_change() {
    for change in [
        ("bus/iio/devices/iio:device1/in_intensity_calibscale", "8"),
        ("bus/iio/devices/iio:device1/name", "other"),
    ] {
        let sysfs = Sysfs::new();
        sysfs.light(1);
        let files = Swapping {
            sysfs: &sysfs,
            trigger: "in_intensity0_raw",
            change,
            done: Cell::new(false),
        };
        assert!(matches!(light::read(&files), Err(Error::Changed(_))));
    }
}

#[test]
fn passes_on_sensor_read_errors() {
    let sysfs = Sysfs::new();
    sysfs.light(1);
    sysfs.zone(0, "cpu-thermal", "33391");
    for (path, errno) in [("in_intensity1_raw", 121), ("iio:device1/name", 5)] {
        let files = Faulty {
            tree: sysfs.tree(),
            path,
            errno,
        };
        match light::read(&files) {
            Err(Error::Io(_, e)) => assert_eq!(e.raw_os_error(), Some(errno)),
            other => panic!("{other:?}"),
        }
    }
    let files = Faulty {
        tree: sysfs.tree(),
        path: "temp",
        errno: 61,
    };
    assert!(matches!(thermal::read(&files), Err(Error::Io(..))));
}

#[test]
fn finds_the_cpu_zone_by_type() {
    let sysfs = Sysfs::new();
    assert!(matches!(
        thermal::read(&sysfs.tree()),
        Err(Error::Absent(_))
    ));
    sysfs.zone(0, "battery", "20000");
    sysfs.zone(1, "cpu-thermal", "33391");
    let cpu = thermal::read(&sysfs.tree()).unwrap();
    assert_eq!(cpu.millidegrees, 33391);
    assert!(cpu.device.ends_with("thermal_zone1"));
    sysfs.put("class/thermal/thermal_zone1/temp", "-1500");
    assert_eq!(thermal::read(&sysfs.tree()).unwrap().millidegrees, -1500);
    for bad in [
        "warm",
        "",
        "33.391",
        "-274000",
        "-2147483648",
        "-20001",
        "150001",
    ] {
        sysfs.put("class/thermal/thermal_zone1/temp", bad);
        assert!(
            matches!(thermal::read(&sysfs.tree()), Err(Error::Invalid(..))),
            "{bad:?}"
        );
    }
    sysfs.zone(2, "cpu-thermal", "1");
    assert!(matches!(
        thermal::read(&sysfs.tree()),
        Err(Error::Ambiguous(..))
    ));
}
