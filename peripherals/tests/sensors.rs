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

#[test]
fn reads_the_hottest_of_six() {
    let sysfs = Sysfs::new();
    sysfs.zone(1, "cpu-thermal", "-274000");
    for (reading, hottest) in [
        ("3000 1000 6000 2000 5000 4000", 6000),
        ("-5000 -1000 -20000 -3000 -4000 -2000", -1000),
        ("-20000 150000 0 100 -1 20000", 150000),
    ] {
        sysfs.put("class/thermal/thermal_zone1/opendot_temperatures", reading);
        let cpu = thermal::read(&sysfs.tree()).unwrap();
        assert_eq!(cpu.millidegrees, hottest, "{reading}");
        assert!(cpu.device.ends_with("thermal_zone1"));
    }
}

#[test]
fn refuses_unexpected_temperatures() {
    let sysfs = Sysfs::new();
    sysfs.zone(1, "cpu-thermal", "40000");
    let path = sysfs
        .0
        .join("class/thermal/thermal_zone1/opendot_temperatures");
    for bad in [
        "1000 2000 -274000 4000 5000 6000\n",
        "1000 2000 3000 4000 5000 150001\n",
        "1000 2000 3000 4000 5000 -20001\n",
        "1000 2000 3000 4000 5000\n",
        "1000 2000 3000 4000 5000 6000 7000\n",
        "warm 2000 3000 4000 5000 6000\n",
        "0100 2000 3000 4000 5000 6000\n",
        "1000  2000 3000 4000 5000 6000\n",
        "1000 2000 3000 4000 5000 6000 \n",
        "1000 2000 3000 4000 5000 6000",
    ] {
        std::fs::write(&path, bad).unwrap();
        assert!(
            matches!(thermal::read(&sysfs.tree()), Err(Error::Invalid(..))),
            "{bad:?}"
        );
    }
}

#[test]
fn propagates_temperature_read_faults() {
    let sysfs = Sysfs::new();
    sysfs.zone(1, "cpu-thermal", "40000");
    let files = Faulty {
        tree: sysfs.tree(),
        path: "opendot_temperatures",
        errno: 5,
    };
    match thermal::read(&files) {
        Err(Error::Io(_, e)) => assert_eq!(e.raw_os_error(), Some(5)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn keeps_requiring_six_after_seeing_the_attribute() {
    let sysfs = Sysfs::new();
    sysfs.zone(1, "cpu-thermal", "40000");
    sysfs.put("class/thermal/thermal_zone1/opendot_temperatures", "bad");
    let mut reader = thermal::Reader::default();
    assert!(matches!(
        reader.read(&sysfs.tree()),
        Err(Error::Invalid(..))
    ));
    sysfs.remove("class/thermal/thermal_zone1/opendot_temperatures");
    assert!(matches!(reader.read(&sysfs.tree()), Err(Error::Io(..))));
    assert_eq!(thermal::read(&sysfs.tree()).unwrap().millidegrees, 40000);
}
