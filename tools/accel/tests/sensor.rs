mod common;

use common::{Spec, Sys};
use opendot_accel::{
    Error,
    accel::{self, MountMatrix},
    files::{Files, Tree},
};
use std::{cell::Cell, io, path::PathBuf};

fn tree(sys: &Sys) -> Tree {
    Tree::new(sys.sys())
}

#[test]
fn reads_both_chips_on_any_device_number() {
    for (number, name) in [(0, "lis2dh12_accel"), (7, "lis2dw12")] {
        let sys = Sys::new();
        sys.iio(0, "tsl2540");
        sys.iio(1, "other");
        let device = sys.sensor(
            number + 2,
            name,
            &Spec {
                raw: ["100", "-200", "1000"],
                ..Spec::default()
            },
        );
        let reading = accel::read(&tree(&sys)).unwrap();
        assert_eq!(reading.device, device);
        assert_eq!(reading.name, name);
        assert_eq!(reading.raw, [100, -200, 1000]);
        let expected = [0.9806, -1.9612, 9.806];
        for (got, want) in reading.acceleration.iter().zip(expected) {
            assert!((got - want).abs() < 1e-9, "{got} vs {want}");
        }
        assert!((reading.magnitude() - 10.0 * (0.01f64 + 0.04 + 1.0).sqrt() * 0.9806).abs() < 1e-9);
        assert_eq!(reading.settings.scale_micro, 9806);
        assert_eq!(reading.settings.sampling_frequency, 1);
        assert!(!reading.at_range_limit());
    }
}

#[test]
fn rotation_matrix_is_applied_row_major() {
    let sys = Sys::new();
    sys.sensor(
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
    let reading = accel::read(&tree(&sys)).unwrap();
    let want = [0.0, 10.0, 0.0];
    for (got, want) in reading.acceleration.iter().zip(want) {
        assert!((got - want).abs() < 1e-9, "{:?}", reading.acceleration);
    }
    assert!((reading.magnitude() - 10.0).abs() < 1e-9);
}

#[test]
fn range_limits_are_flagged() {
    for (raw, limit) in [
        (["-2048", "0", "0"], true),
        (["0", "2047", "0"], true),
        (["0", "0", "2044"], true),
        (["-2043", "2043", "5"], false),
    ] {
        let sys = Sys::new();
        sys.sensor(
            0,
            "lis2dw12",
            &Spec {
                raw,
                ..Spec::default()
            },
        );
        assert_eq!(accel::read(&tree(&sys)).unwrap().at_range_limit(), limit);
    }
}

#[test]
fn bad_raw_values_are_rejected() {
    for raw in ["2048", "-2049", "garbage", "", "1.5"] {
        let sys = Sys::new();
        sys.sensor(
            0,
            "lis2dw12",
            &Spec {
                raw: ["0", raw, "0"],
                ..Spec::default()
            },
        );
        match accel::read(&tree(&sys)) {
            Err(Error::Invalid { path, .. }) => assert!(path.ends_with("in_accel_y_raw"), "{path}"),
            other => panic!("{raw:?}: {other:?}"),
        }
    }
}

#[test]
fn bad_settings_are_rejected() {
    let cases = [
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
    ];
    for (i, spec) in cases.iter().enumerate() {
        let sys = Sys::new();
        sys.sensor(0, "lis2dh12_accel", spec);
        assert!(
            matches!(accel::read(&tree(&sys)), Err(Error::Invalid { .. })),
            "case {i}"
        );
        assert!(
            matches!(accel::status(&tree(&sys)), Err(Error::Invalid { .. })),
            "status case {i}"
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
    let sys = Sys::new();
    assert!(matches!(accel::read(&tree(&sys)), Err(Error::Absent)));
    sys.iio(0, "tsl2540");
    assert!(matches!(accel::status(&tree(&sys)), Err(Error::Absent)));
    sys.client("1-0029", "tsl2540", true);
    assert!(matches!(accel::discover(&tree(&sys)), Err(Error::Absent)));
}

#[test]
fn bound_client_without_iio_device_is_absent_unbound_client_is_unbound() {
    let sys = Sys::new();
    sys.client("1-0019", "lis2dh12-accel", true);
    assert!(matches!(accel::discover(&tree(&sys)), Err(Error::Absent)));
    for name in ["lis2dh12-accel", "lis2dh12_accel", "lis2dw12"] {
        let sys = Sys::new();
        sys.client("1-0019", name, false);
        match accel::discover(&tree(&sys)) {
            Err(Error::Unbound { client }) => assert_eq!(client, "1-0019"),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn two_sensors_are_ambiguous() {
    let sys = Sys::new();
    sys.sensor(0, "lis2dh12_accel", &Spec::default());
    sys.sensor(1, "lis2dw12", &Spec::default());
    match accel::read(&tree(&sys)) {
        Err(Error::Ambiguous(found)) => assert_eq!(found, ["iio:device0", "iio:device1"]),
        other => panic!("{other:?}"),
    }
}

#[test]
fn status_reports_tap_support() {
    let sys = Sys::new();
    let device = sys.sensor(0, "lis2dh12_accel", &Spec::default());
    let status = accel::status(&tree(&sys)).unwrap();
    assert!(!status.tap.single && !status.tap.double);
    sys.taps(&device, Some("0"), None);
    let status = accel::status(&tree(&sys)).unwrap();
    assert!(status.tap.single && !status.tap.double);
    assert_eq!(status.settings.sampling_frequency, 1);
}

struct Flipping<'a> {
    inner: Tree,
    sys: &'a Sys,
    reads: Cell<u32>,
    at: u32,
    path: &'static str,
    value: &'static str,
}

impl Files for Flipping<'_> {
    fn read(&self, path: &str) -> io::Result<String> {
        let n = self.reads.get() + 1;
        self.reads.set(n);
        let text = self.inner.read(path);
        if n == self.at {
            self.sys.put(self.path, self.value);
        }
        text
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        self.inner.list(path)
    }

    fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        self.inner.resolve(path)
    }
}

fn flipped(path: &'static str, value: &'static str) -> Result<accel::Reading, Error> {
    let sys = Sys::new();
    sys.sensor(0, "lis2dh12_accel", &Spec::default());
    let files = Flipping {
        inner: tree(&sys),
        sys: &sys,
        reads: Cell::new(0),
        at: 11,
        path,
        value,
    };
    accel::read(&files)
}

#[test]
fn settings_or_name_changing_mid_read_is_reported() {
    let base = "bus/iio/devices/iio:device0";
    let freq: &'static str = Box::leak(format!("{base}/sampling_frequency").into_boxed_str());
    let name: &'static str = Box::leak(format!("{base}/name").into_boxed_str());
    let scale: &'static str = Box::leak(format!("{base}/in_accel_y_scale").into_boxed_str());
    assert!(matches!(flipped(freq, "10"), Err(Error::Changed)));
    assert!(matches!(flipped(name, "lis2dw12"), Err(Error::Changed)));
    assert!(matches!(
        flipped(scale, "0.019613"),
        Err(Error::Invalid { .. })
    ));
    assert!(flipped(freq, "1").is_ok());
}
