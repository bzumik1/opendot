mod common;

use common::Sysfs;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::Path,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_opendot-room-temp"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn trees() -> (Sysfs, Sysfs) {
    let sysfs = Sysfs::new();
    sysfs.board([22_600, 23_100, 25_000, 24_000, 21_000]);
    let proc = Sysfs::new();
    proc.put("uptime", "10000.55 20000.11");
    (sysfs, proc)
}

fn path(sysfs: &Sysfs) -> &str {
    sysfs.0.to_str().unwrap()
}

fn contents(root: &Path) -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
    fn walk(
        base: &Path,
        dir: &Path,
        into: &mut BTreeMap<String, (Vec<u8>, std::time::SystemTime)>,
    ) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.path();
            let key = name.strip_prefix(base).unwrap().display().to_string();
            let meta = fs::metadata(&name).unwrap();
            if meta.is_dir() {
                walk(base, &name, into);
            } else {
                into.insert(key, (fs::read(&name).unwrap(), meta.modified().unwrap()));
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

#[test]
fn read_prints_one_json_line() {
    let (sysfs, proc) = trees();
    let config = proc.0.join("room.conf");
    fs::write(&config, "offset = 5.55\n").unwrap();
    let output = run(&[
        "read",
        "--sysfs",
        path(&sysfs),
        "--proc",
        path(&proc),
        "--config",
        config.to_str().unwrap(),
        "--loaded",
        "no",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    assert_eq!(text.lines().count(), 1);
    assert!(text.starts_with(
        r#"{"room_temperature_c":17.05,"state":"settled","calibrated":true,"trustworthy":true,"weighted_c":22.6,"offset_c":5.55,"uptime_s":10000,"sensors":{"ntc0":{"millidegrees":22600,"celsius":22.6},"ntc1":{"millidegrees":23100,"celsius":23.1},"ntc2":{"millidegrees":25000,"celsius":25},"#
    ), "{text}");
    assert!(
        text.contains(r#""cpu_c":45,"adc_gain_error_percent":0}"#),
        "{text}"
    );
}

#[test]
fn read_without_calibration_or_load_information() {
    let (sysfs, proc) = trees();
    let output = run(&["read", "--sysfs", path(&sysfs), "--proc", path(&proc)]);
    let text = stdout(&output);
    assert!(text.contains(r#""room_temperature_c":17.1,"state":"load_unknown","calibrated":false,"trustworthy":false"#), "{text}");
    let output = run(&[
        "read",
        "--sysfs",
        path(&sysfs),
        "--proc",
        path(&proc),
        "--loaded",
        "yes",
    ]);
    assert!(stdout(&output).contains(r#""state":"load_settling""#));
    proc.put("uptime", "100.0 5.0");
    let output = run(&[
        "read",
        "--sysfs",
        path(&sysfs),
        "--proc",
        path(&proc),
        "--loaded",
        "no",
    ]);
    assert!(stdout(&output).contains(r#""state":"warming_up""#));
}

#[test]
fn read_without_an_estimate_exits_one_but_prints() {
    let (sysfs, proc) = trees();
    sysfs.remove("class/thermal/thermal_zone3");
    let output = run(&["read", "--sysfs", path(&sysfs), "--proc", path(&proc)]);
    assert_eq!(output.status.code(), Some(1));
    let text = stdout(&output);
    assert!(text.starts_with(r#"{"room_temperature_c":null,"state":null,"calibrated":false,"trustworthy":false,"weighted_c":null,"#), "{text}");
    assert!(
        text.contains(r#""error":"ntc0: no usable reading"#),
        "{text}"
    );
    assert!(
        text.contains(r#""ntc0":{"error":"no ap-ntc0-thermal zone found"}"#),
        "{text}"
    );
    let (sysfs, proc) = trees();
    proc.remove("uptime");
    let output = run(&["read", "--sysfs", path(&sysfs), "--proc", path(&proc)]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).contains(r#""uptime_s":null"#));
    assert!(stdout(&output).contains("cannot read the uptime"));
}

#[test]
fn a_failing_optional_sensor_is_reported_inline() {
    let (sysfs, proc) = trees();
    sysfs.ntc(1, 130_000);
    sysfs.remove("class/thermal/thermal_zone0");
    let output = run(&["read", "--sysfs", path(&sysfs), "--proc", path(&proc)]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    assert!(text.contains(r#""ntc1":{"error":""#), "{text}");
    assert!(text.contains("thermistor circuit's range"));
    assert!(text.contains(r#""cpu_c":null"#));
}

#[test]
fn a_zero_room_never_prints_a_negative_zero() {
    let (sysfs, proc) = trees();
    sysfs.ntc(0, 5_499);
    let output = run(&["read", "--sysfs", path(&sysfs), "--proc", path(&proc)]);
    let text = stdout(&output);
    assert!(text.starts_with(r#"{"room_temperature_c":0,"#), "{text}");
    assert!(!text.contains("-0,") && !text.contains("-0."));
}

#[test]
fn watch_repeats_and_survives_errors() {
    let (sysfs, proc) = trees();
    let start = Instant::now();
    let output = run(&[
        "watch",
        "--sysfs",
        path(&sysfs),
        "--proc",
        path(&proc),
        "--count",
        "2",
        "--interval",
        "1",
        "--loaded",
        "no",
    ]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout(&output).lines().count(), 2);
    assert!(start.elapsed() >= Duration::from_secs(1));
    sysfs.remove("class/thermal/thermal_zone3");
    let output = run(&[
        "watch",
        "--sysfs",
        path(&sysfs),
        "--proc",
        path(&proc),
        "--count",
        "2",
        "--interval",
        "1",
    ]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    assert_eq!(text.lines().count(), 2);
    assert!(
        text.lines()
            .all(|l| l.contains(r#""room_temperature_c":null"#))
    );
}

#[test]
fn watch_survives_a_closed_stdout() {
    let (sysfs, proc) = trees();
    let mut child = Command::new(env!("CARGO_BIN_EXE_opendot-room-temp"))
        .args([
            "watch",
            "--interval",
            "1",
            "--sysfs",
            path(&sysfs),
            "--proc",
            path(&proc),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let mut message = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut message)
        .unwrap();
    let status = child.wait().unwrap();
    assert!(!message.contains("panicked"), "{message}");
    assert_eq!(status.code(), Some(0));
}

#[test]
fn status_lists_what_is_there() {
    let (sysfs, proc) = trees();
    sysfs.remove("class/thermal/thermal_zone6");
    let config = proc.0.join("room.conf");
    fs::write(
        &config,
        "ntc0.weight = 0.5\nntc4.weight = 0.5\noffset = 5\n",
    )
    .unwrap();
    let output = run(&[
        "status",
        "--sysfs",
        path(&sysfs),
        "--proc",
        path(&proc),
        "--config",
        config.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    assert_eq!(text.lines().count(), 1);
    assert!(
        text.contains(r#"{"entry":"class/hwmon/hwmon0","name":"mt8519"}"#),
        "{text}"
    );
    assert!(text.contains(r#""calibration":{"calibrated":true,"offset_c":5,"warm_up_s":6000,"load_settle_s":6000,"smoothing_s":0,"terms":[{"sensor":"ntc0","weight":0.5,"time_constant_s":0},{"sensor":"ntc4","weight":0.5,"time_constant_s":0}]}"#), "{text}");
    assert!(text.contains(r#""ntc3":{"present":false}"#), "{text}");
    assert!(
        text.contains(r#""ntc0":{"present":true,"device":"class/thermal/thermal_zone3"}"#),
        "{text}"
    );
}

#[test]
fn bad_usage_exits_two() {
    let (sysfs, _proc) = trees();
    let s = path(&sysfs);
    for args in [
        vec![],
        vec!["bogus"],
        vec!["read", "--interval", "5"],
        vec!["read", "--count", "1"],
        vec!["watch", "--interval", "0"],
        vec!["watch", "--interval", "601"],
        vec!["watch", "--interval", "x"],
        vec!["watch", "--count", "-1"],
        vec!["read", "--loaded", "maybe"],
        vec!["status", "--loaded", "yes"],
        vec!["read", "--sysfs"],
        vec!["read", "--unknown", "1"],
        vec!["read", s],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(stderr(&output).starts_with("usage:"), "{args:?}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn a_bad_config_exits_one_with_a_message() {
    let (sysfs, proc) = trees();
    let config = proc.0.join("room.conf");
    for command in ["read", "watch", "status"] {
        let output = run(&[
            command,
            "--sysfs",
            path(&sysfs),
            "--proc",
            path(&proc),
            "--config",
            config.to_str().unwrap(),
        ]);
        assert_eq!(output.status.code(), Some(1));
        assert!(stderr(&output).contains("room.conf"), "{}", stderr(&output));
        assert!(output.stdout.is_empty());
    }
    fs::write(&config, "offset = 1\nbogus = 2\n").unwrap();
    let output = run(&[
        "read",
        "--sysfs",
        path(&sysfs),
        "--proc",
        path(&proc),
        "--config",
        config.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("line 2"));
    assert!(output.stdout.is_empty());
}

#[test]
fn nothing_in_the_trees_is_modified() {
    let (sysfs, proc) = trees();
    let config = proc.0.join("room.conf");
    fs::write(&config, "offset = 5.55\n").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let before = (contents(&sysfs.0), contents(&proc.0));
    for args in [
        vec!["read", "--loaded", "no"],
        vec!["status"],
        vec!["watch", "--count", "2", "--interval", "1"],
    ] {
        let mut full = vec![
            args[0],
            "--sysfs",
            path(&sysfs),
            "--proc",
            path(&proc),
            "--config",
            config.to_str().unwrap(),
        ];
        full.extend(&args[1..]);
        assert_eq!(run(&full).status.code(), Some(0));
    }
    assert!(before == (contents(&sysfs.0), contents(&proc.0)));
}
