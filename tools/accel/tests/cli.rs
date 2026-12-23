mod common;

use common::{Spec, Sys};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_opendot-accel");

fn command() -> Command {
    match std::env::var_os("ACCEL_TEST_RUNNER") {
        Some(runner) => {
            let mut command = Command::new(runner);
            command.arg(BIN);
            command
        }
        None => Command::new(BIN),
    }
}

fn accel(sys: &Sys, args: &[&str]) -> Output {
    command()
        .arg("--root")
        .arg(&sys.root)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

#[test]
fn read_prints_one_json_line() {
    let sys = Sys::new();
    sys.sensor(
        3,
        "lis2dh12_accel",
        &Spec {
            raw: ["-2048", "0", "1000"],
            matrix: "0, -1, 0; 1, 0, 0; 0, 0, 1",
            ..Spec::default()
        },
    );
    let out = accel(&sys, &["read"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(out.stderr.is_empty());
    assert_eq!(
        stdout(&out),
        concat!(
            r#"{"device":"iio:device3","name":"lis2dh12_accel","raw":{"x":-2048,"y":0,"z":1000},"#,
            r#""acceleration":{"x":0.000000,"y":-20.082688,"z":9.806000},"magnitude":22.348870,"#,
            r#""unit":"m/s²","at_range_limit":true,"scale":0.009806,"sampling_frequency":1,"#,
            r#""mount_matrix":[[0,-1,0],[1,0,0],[0,0,1]]}"#,
            "\n"
        )
    );
}

#[test]
fn status_with_sensor_lists_settings_and_tap_support() {
    let sys = Sys::new();
    let device = sys.sensor(
        0,
        "lis2dw12",
        &Spec {
            scale: ["0.009571"; 3],
            scale_available: "0.009571 0.019142 0.038285 0.076570",
            ..Spec::default()
        },
    );
    sys.taps(&device, None, Some("0"));
    let out = accel(&sys, &["status"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        concat!(
            r#"{"present":true,"device":"iio:device0","name":"lis2dw12","scale":0.009571,"#,
            r#""sampling_frequency":1,"mount_matrix":[[1,0,0],[0,1,0],[0,0,1]],"#,
            r#""tap_events":{"single":false,"double":true}}"#,
            "\n"
        )
    );
}

#[test]
fn status_without_sensor_exits_zero_with_a_reason() {
    let sys = Sys::new();
    let out = accel(&sys, &["status"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        concat!(
            r#"{"present":false,"reason":"absent","message":"no accelerometer found"}"#,
            "\n"
        )
    );
    sys.client("1-0019", "lis2dh12-accel", false);
    let out = accel(&sys, &["status"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout(&out).starts_with(r#"{"present":false,"reason":"unbound","message":"#));
}

#[test]
fn read_without_sensor_exits_three() {
    let sys = Sys::new();
    let out = accel(&sys, &["read"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        "{\"error\":\"absent\",\"message\":\"no accelerometer found\"}\n"
    );
    sys.client("1-0019", "lis2dw12", false);
    let out = accel(&sys, &["read"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(stderr(&out).starts_with(r#"{"error":"unbound""#));
}

#[test]
fn invalid_sensor_data_exits_one() {
    let sys = Sys::new();
    sys.sensor(
        0,
        "lis2dw12",
        &Spec {
            raw: ["4000", "0", "0"],
            ..Spec::default()
        },
    );
    let out = accel(&sys, &["read"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).starts_with(r#"{"error":"invalid","message":""#));
    sys.sensor(1, "lis2dh12_accel", &Spec::default());
    let out = accel(&sys, &["read"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).starts_with(r#"{"error":"ambiguous""#));
}

#[test]
fn watch_without_event_support_exits_three_and_writes_nothing() {
    let sys = Sys::new();
    let device = sys.sensor(0, "lis2dh12_accel", &Spec::default());
    let before: Vec<_> = std::fs::read_dir(sys.sys().join("bus/iio/devices").join(&device))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let out = accel(&sys, &["watch-tap", "--count", "1", "--timeout", "1"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        "{\"error\":\"unsupported\",\"message\":\"the driver offers no tap events\"}\n"
    );
    let after: Vec<_> = std::fs::read_dir(sys.sys().join("bus/iio/devices").join(&device))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before.len(), after.len());
}

#[test]
fn watch_with_a_missing_device_node_fails_and_leaves_the_switches_alone() {
    let sys = Sys::new();
    let device = sys.sensor(0, "lis2dh12_accel", &Spec::default());
    sys.taps(&device, Some("0"), Some("0"));
    let out = accel(&sys, &["watch-tap", "--count", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).starts_with(r#"{"error":"io""#));
    assert_eq!(
        sys.get("bus/iio/devices/iio:device0/events/in_accel_gesture_singletap_en"),
        "0"
    );
    assert_eq!(
        sys.get("bus/iio/devices/iio:device0/events/in_accel_gesture_doubletap_en"),
        "0"
    );
}

#[test]
fn usage_errors_exit_two() {
    let sys = Sys::new();
    let cases: &[&[&str]] = &[
        &[],
        &["bogus"],
        &["read", "extra"],
        &["watch-tap", "--count", "0"],
        &["watch-tap", "--count", "x"],
        &["watch-tap", "--timeout", "-1"],
        &["watch-tap", "--timeout", "NaN"],
        &["watch-tap", "--debounce-ms"],
        &["watch-tap", "--bogus"],
    ];
    for args in cases {
        let out = accel(&sys, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
        assert!(
            stderr(&out).starts_with(r#"{"error":"usage","message":""#),
            "{args:?}"
        );
    }
    let out = command().arg("--root").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}
