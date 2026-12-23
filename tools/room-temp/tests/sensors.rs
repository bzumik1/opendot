mod common;

use common::{Swapping, Sysfs};
use opendot_room_temp::{
    Error,
    sensors::{self, Sensor, Snapshot, adc_gain_error_percent},
};
use std::cell::Cell;

#[test]
fn names_and_zones() {
    let names: Vec<_> = Sensor::ALL.iter().map(|s| (s.name(), s.zone())).collect();
    assert_eq!(names[0], ("ntc0", "ap-ntc0-thermal"));
    assert_eq!(names[4], ("ntc4", "ap-ntc4-thermal"));
    assert_eq!(names.len(), 5);
}

#[test]
fn finds_zones_by_type_not_by_index() {
    let sysfs = Sysfs::new();
    sysfs.zone(9, "ap-ntc0-thermal", 22_600);
    sysfs.zone(2, "ap-ntc1-thermal", 23_100);
    sysfs.zone(0, "ap-ntc2-thermal", 24_000);
    sysfs.zone(7, "ap-ntc3-thermal", 25_000);
    sysfs.zone(4, "ap-ntc4-thermal", 26_000);
    sysfs.zone(1, "cpu-thermal", 51_000);
    let snapshot = Snapshot::take(&sysfs.tree());
    let got: Vec<_> = Sensor::ALL
        .iter()
        .map(|s| snapshot.get(*s).as_ref().unwrap().millidegrees)
        .collect();
    assert_eq!(got, [22_600, 23_100, 24_000, 25_000, 26_000]);
    assert!(
        snapshot
            .get(Sensor::Ntc0)
            .as_ref()
            .unwrap()
            .device
            .ends_with("thermal_zone9")
    );
    assert_eq!(snapshot.cpu.unwrap().millidegrees, 51_000);
}

#[test]
fn a_duplicate_zone_is_ambiguous_and_only_that_sensor_fails() {
    let sysfs = Sysfs::new();
    sysfs.board([22_000, 23_000, 24_000, 25_000, 26_000]);
    sysfs.zone(20, "ap-ntc1-thermal", 1);
    let snapshot = Snapshot::take(&sysfs.tree());
    assert!(matches!(
        snapshot.get(Sensor::Ntc1),
        Err(Error::Ambiguous(..))
    ));
    assert!(snapshot.get(Sensor::Ntc0).is_ok());
}

#[test]
fn missing_optional_sensors_degrade() {
    let sysfs = Sysfs::new();
    sysfs.ntc(0, 22_000);
    let snapshot = Snapshot::take(&sysfs.tree());
    assert!(snapshot.get(Sensor::Ntc0).is_ok());
    for sensor in [Sensor::Ntc1, Sensor::Ntc2, Sensor::Ntc3, Sensor::Ntc4] {
        assert!(matches!(snapshot.get(sensor), Err(Error::Absent(_))));
    }
    assert!(snapshot.cpu.is_none());
}

#[test]
fn a_missing_thermal_class_is_absent_for_all() {
    let sysfs = Sysfs::new();
    let snapshot = Snapshot::take(&sysfs.tree());
    assert!(
        Sensor::ALL
            .iter()
            .all(|s| matches!(snapshot.get(*s), Err(Error::Absent(_))))
    );
}

#[test]
fn a_changed_type_during_the_reading_is_refused() {
    let sysfs = Sysfs::new();
    sysfs.board([22_000, 23_000, 24_000, 25_000, 26_000]);
    let files = Swapping {
        sysfs: &sysfs,
        trigger: "thermal_zone3/temp",
        change: ("class/thermal/thermal_zone3/type", "other"),
        done: Cell::new(false),
    };
    assert!(matches!(
        sensors::read(&files, Sensor::Ntc0),
        Err(Error::Changed(_))
    ));
}

#[test]
fn range_bounds_are_inclusive() {
    for (value, valid) in [
        (-5_501, false),
        (-5_500, true),
        (0, true),
        (120_000, true),
        (120_001, false),
        (i64::from(i32::MAX), false),
        (i64::from(i32::MIN), false),
    ] {
        let sysfs = Sysfs::new();
        sysfs.ntc(0, value);
        let result = sensors::read(&sysfs.tree(), Sensor::Ntc0);
        assert_eq!(result.is_ok(), valid, "{value}");
        if !valid {
            let text = result.unwrap_err().to_string();
            assert!(text.contains("thermistor circuit's range"), "{text}");
            assert!(text.contains("1500 mV"), "{text}");
        }
    }
}

#[test]
fn garbage_is_invalid() {
    for text in ["x", "", "1.5", "99999999999", "--1"] {
        let sysfs = Sysfs::new();
        sysfs.put("class/thermal/thermal_zone0/type", "ap-ntc0-thermal");
        sysfs.put("class/thermal/thermal_zone0/temp", text);
        assert!(
            matches!(
                sensors::read(&sysfs.tree(), Sensor::Ntc0),
                Err(Error::Invalid(..))
            ),
            "{text:?}"
        );
    }
}

#[test]
fn the_cpu_reading_has_its_own_range_and_is_optional() {
    let sysfs = Sysfs::new();
    sysfs.zone(0, "cpu-thermal", 150_001);
    assert!(Snapshot::take(&sysfs.tree()).cpu.is_none());
    sysfs.zone(0, "cpu-thermal", -20_000);
    assert_eq!(
        Snapshot::take(&sysfs.tree()).cpu.unwrap().millidegrees,
        -20_000
    );
    sysfs.zone(0, "cpu-thermal", 150_000);
    assert!(Snapshot::take(&sysfs.tree()).cpu.is_some());
}

#[test]
fn adc_gain_error() {
    assert!(adc_gain_error_percent(25_000).unwrap().abs() < 1e-9);
    let at = adc_gain_error_percent(24_570).unwrap();
    assert!((at - 1.0).abs() < 0.05, "{at}");
    let below = adc_gain_error_percent(25_430).unwrap();
    assert!(below < 0.0 && (below + 1.0).abs() < 0.05, "{below}");
    assert!(adc_gain_error_percent(10_000).is_none());
    assert!(adc_gain_error_percent(40_000).is_none());
    assert!(adc_gain_error_percent(-5_000).is_none());
}

#[test]
fn inventory_lists_names_and_skips_what_vanished() {
    let sysfs = Sysfs::new();
    sysfs.board([22_000, 23_000, 24_000, 25_000, 26_000]);
    std::fs::create_dir_all(sysfs.0.join("class/thermal/thermal_zone99")).unwrap();
    std::fs::create_dir_all(sysfs.0.join("class/thermal/cooling_device0")).unwrap();
    let found = sensors::inventory(&sysfs.tree());
    assert!(found.contains(&("class/hwmon/hwmon0".into(), "mt8519".into())));
    assert!(found.contains(&("bus/iio/devices/iio:device0".into(), "mt8519-auxadc".into())));
    assert!(found.contains(&("class/thermal/thermal_zone0".into(), "cpu-thermal".into())));
    assert!(found.contains(&(
        "class/thermal/thermal_zone3".into(),
        "ap-ntc0-thermal".into()
    )));
    assert_eq!(found.len(), 8);
    assert!(sensors::inventory(&Sysfs::new().tree()).is_empty());
}
