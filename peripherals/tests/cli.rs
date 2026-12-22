mod common;

use common::Sysfs;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::SystemTime,
};

fn cli() -> Command {
    let binary = env!("CARGO_BIN_EXE_opendot-peripherals");
    let variable = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "aarch64") if cfg!(target_env = "musl") => {
            "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER"
        }
        ("linux", "arm") if cfg!(all(target_env = "musl", target_abi = "eabihf")) => {
            "CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUNNER"
        }
        _ => return Command::new(binary),
    };
    let runner = std::env::var(variable).unwrap_or_default();
    let mut args = runner.split_whitespace();
    let Some(executable) = args.next() else {
        return Command::new(binary);
    };
    let mut command = Command::new(executable);
    command.args(args).arg(binary);
    command
}

fn run(args: &[&str]) -> Output {
    cli().args(args).output().unwrap()
}

fn snapshot(dir: &Path, into: &mut BTreeMap<PathBuf, (String, SystemTime)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            snapshot(&path, into);
        } else if meta.is_file() {
            let text = fs::read_to_string(&path).unwrap();
            into.insert(path, (text, meta.modified().unwrap()));
        }
    }
}

fn bench() -> Sysfs {
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    sysfs.put("bus/iio/devices/iio:device0/name", "mt8519-auxadc");
    sysfs.light(1);
    sysfs.zone(0, "cpu-thermal", "33391");
    sysfs.bench_input(0);
    sysfs
}

#[test]
fn inventory_and_simulation_change_no_file() {
    let sysfs = bench();
    let root = sysfs.0.to_str().unwrap();
    let mut before = BTreeMap::new();
    snapshot(&sysfs.0, &mut before);

    let out = run(&["inventory", "--sysfs", root]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    for part in [
        r#""chip":"lp5036","physical_order":null"#,
        r#""multi_index":["green","red","blue"]"#,
        r#""visible_raw":321"#,
        r#""lux":null"#,
        r#""millidegrees":33391,"six_readings":false"#,
        r#""event":"event0","dev":"13:64""#,
    ] {
        assert!(text.contains(part), "{part} not in {text}");
    }

    let simulate = ["simulate", "--sysfs", root, "--ceiling", "20"];
    let out = run(&[&simulate[..], &["--mute", "off", "--voice", "streaming"]].concat());
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("simulated, nothing written: Shown\n"));
    assert!(text.contains("lp5036:ledmod_11/multi_intensity <- 0 0 20\n"));

    let out = run(&[&simulate[..], &["--voice", "streaming"]].concat());
    assert_eq!(out.stdout, b"simulated, nothing written: Released\n");

    let mut after = BTreeMap::new();
    snapshot(&sysfs.0, &mut after);
    assert_eq!(before, after);
}

#[test]
fn inventory_reports_complete_and_invalid_scans() {
    let sysfs = bench();
    let path = "class/thermal/thermal_zone0/opendot_temperatures";
    let args = ["inventory", "--sysfs", sysfs.0.to_str().unwrap()];
    sysfs.put(path, "30123 32100 33789 32456 31500 31222");
    let out = run(&args);
    assert!(out.status.success());
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains(r#""millidegrees":33789,"six_readings":true"#)
    );
    sysfs.put(path, "30123 32100 33789 32456 -274000 31222");
    let out = run(&args);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(r#""cpu":{"error":"#));
    assert!(!text.contains("millidegrees"));
    assert!(text.contains(r#""visible_raw":321"#));
}

#[test]
fn inventory_reports_each_missing_part() {
    let sysfs = bench();
    sysfs.remove("class/thermal");
    let out = run(&["inventory", "--sysfs", sysfs.0.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(r#""cpu":{"error":"no cpu-thermal zone found"}"#));
    assert!(text.contains(r#""visible_raw":321"#));
}

#[test]
fn refuses_incomplete_options() {
    for args in [
        &[][..],
        &["simulate"],
        &["simulate", "--ceiling", "0"],
        &["simulate", "--ceiling", "256"],
        &["simulate", "--ceiling", "9", "--voice", "new"],
        &["simulate", "--ceiling", "9", "--volume", "101"],
        &["inventory", "--ceiling", "9"],
        &["inventory", "--sysfs"],
        &["inventory", "--proc", "/proc"],
        &["telemetry", "--proc"],
        &["telemetry", "--seconds", "1"],
        &["telemetry", "--interface", "../wlan0"],
        &["inputs", "--seconds", "x"],
        &["mute-ring", "--sysfs", "/tmp"],
        &["mute-ring", "--mute", "off"],
        &["mute-ring", "extra"],
    ] {
        assert_eq!(run(args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn a_closed_pipe_is_an_error_not_a_crash() {
    let sysfs = bench();
    let root = sysfs.0.to_str().unwrap();
    for (args, code) in [
        (&["inventory", "--sysfs", root][..], 1),
        (&["simulate", "--sysfs", root, "--ceiling", "9"], 1),
        (&["simulate"], 2),
    ] {
        let closed = || Stdio::from(std::io::pipe().unwrap().1);
        let status = cli()
            .args(args)
            .stdout(closed())
            .stderr(closed())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code), "{args:?}");
    }
}

#[test]
fn inventory_requires_uniform_transfer_support() {
    for chip in ["lp5036", "is31fl3246"] {
        let sysfs = bench();
        if chip == "is31fl3246" {
            sysfs.remove("class/leds");
            sysfs.is31fl3246();
        }
        let inventory = |success: bool, part: &str| {
            let out = run(&["inventory", "--sysfs", sysfs.0.to_str().unwrap()]);
            assert_eq!(out.status.success(), success, "{out:?}");
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(text.contains(part), "{part} not in {text}");
        };
        let path = |i| format!("class/leds/{chip}:ledmod_{i}/opendot_sync");
        inventory(true, r#""synchronous_writes":false"#);
        for i in 0..11 {
            sysfs.put(&path(i), "1");
        }
        inventory(false, "inconsistent ring capabilities");
        sysfs.put(&path(11), "1");
        inventory(true, r#""synchronous_writes":true"#);
        for bad in ["0", "01", "1\n", "1 ", "1\0"] {
            sysfs.put(&path(6), bad);
            inventory(false, "unexpected transfer capability");
        }
    }
}

#[test]
fn telemetry_prints_every_value_and_changes_no_file() {
    let root = Sysfs::new();
    root.telemetry();
    let sys = root.0.join("sys");
    let proc = root.0.join("proc");
    let args = [
        "telemetry",
        "--sysfs",
        sys.to_str().unwrap(),
        "--proc",
        proc.to_str().unwrap(),
    ];
    let mut before = BTreeMap::new();
    snapshot(&root.0, &mut before);
    let out = run(&args);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        concat!(
            r#"{"cpu":{"millidegrees":33789,"passive_trip_millidegrees":85000,"#,
            r#""headroom_millidegrees":51211,"current_khz":1100000,"minimum_khz":500000,"#,
            r#""maximum_khz":2000000,"hardware_minimum_khz":500000,"#,
            r#""hardware_maximum_khz":2000000,"cooling_state":0,"governor":"schedutil","#,
            r#""throttled":false},"load":[0.07,1.23,12.00],"#,
            r#""memory":{"total_kib":500000,"free_kib":200000,"available_kib":320000},"#,
            r#""uptime_seconds":4321,"wifi":{"signal_dbm":-52,"link_quality":58,"#,
            r#""link_quality_maximum":70,"runtime_status":"active","power_save":null}}"#,
            "\n"
        )
    );
    let mut after = BTreeMap::new();
    snapshot(&root.0, &mut after);
    assert_eq!(before, after);

    root.remove("sys/class/net");
    root.put("proc/meminfo", "private text");
    let out = run(&args);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(r#""memory":{"error":"malformed"}"#));
    assert!(text.contains(r#""runtime_status":{"error":"absent"}"#));
    assert!(!text.contains("private"));
    assert!(out.stderr.is_empty());
}
