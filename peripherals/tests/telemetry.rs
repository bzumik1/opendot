mod common;

use common::{Sysfs, wireless};
use opendot_peripherals::telemetry::{
    Classifier, Fault, Held, Interface, Limits, Load, MAX_GAP, Memory, Reader, RuntimeStatus,
    Signal, THROTTLE_HOLD, throttled,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

const ZONE: &str = "sys/class/thermal/thermal_zone0";
const SIX: &str = "sys/class/thermal/thermal_zone0/opendot_temperatures";
const POLICY: &str = "sys/devices/system/cpu/cpufreq/policy0";
const COOLING: &str = "sys/class/thermal/cooling_device0/cur_state";

fn bench() -> (Sysfs, Reader) {
    let root = Sysfs::new();
    root.telemetry();
    let reader = Reader::new(&root.0.join("sys"), &root.0.join("proc"));
    (root, reader)
}

fn wlan() -> Interface {
    Interface::new("wlan0").unwrap()
}

fn write(root: &Sysfs, path: &str, bytes: &[u8]) {
    fs::write(root.0.join(path), bytes).unwrap();
}

#[test]
fn reads_every_value() {
    let (_root, mut reader) = bench();
    let s = reader.snapshot(&wlan());
    assert_eq!(s.temperature, Ok(33_789));
    assert_eq!(s.passive_trip, Ok(85_000));
    assert_eq!(s.headroom(), Ok(51_211));
    assert_eq!(s.frequency.current, Ok(1_100_000));
    assert_eq!(s.frequency.minimum, Ok(500_000));
    assert_eq!(s.frequency.maximum, Ok(2_000_000));
    assert_eq!(s.frequency.hardware_minimum, Ok(500_000));
    assert_eq!(s.frequency.hardware_maximum, Ok(2_000_000));
    assert_eq!(s.frequency.governor.unwrap().name(), "schedutil");
    assert_eq!(s.cooling, Ok(0));
    assert_eq!(s.throttled(), Ok(false));
    let load = Load {
        one: 7,
        five: 123,
        fifteen: 1200,
    };
    assert_eq!(s.load, Ok(load));
    let memory = Memory {
        total_kib: 500_000,
        free_kib: 200_000,
        available_kib: 320_000,
    };
    assert_eq!(s.memory, Ok(memory));
    assert_eq!(memory.available_percent(), 64.0);
    assert_eq!(s.uptime, Ok(Duration::from_millis(4_321_980)));
    assert_eq!(s.signal, Ok(Signal { dbm: -52, link: 58 }));
    assert_eq!(s.runtime_status, Ok(RuntimeStatus::Active));
}

#[test]
fn an_empty_tree_is_absent_everywhere() {
    let root = Sysfs::new();
    let s = Reader::new(&root.0, &root.0).snapshot(&wlan());
    assert_eq!(s.temperature, Err(Fault::Absent));
    assert_eq!(s.passive_trip, Err(Fault::Absent));
    assert_eq!(s.headroom(), Err(Fault::Absent));
    assert_eq!(s.frequency.current, Err(Fault::Absent));
    assert_eq!(s.frequency.governor, Err(Fault::Absent));
    assert_eq!(s.throttled(), Err(Fault::Absent));
    assert_eq!(s.load, Err(Fault::Absent));
    assert_eq!(s.memory, Err(Fault::Absent));
    assert_eq!(s.uptime, Err(Fault::Absent));
    assert_eq!(s.signal, Err(Fault::Absent));
    assert_eq!(s.runtime_status, Err(Fault::Absent));
}

#[test]
fn the_single_temperature_is_only_a_fallback_before_the_six_were_seen() {
    let (root, mut reader) = bench();
    root.remove(SIX);
    assert_eq!(reader.temperature(), Ok(33_391));
    root.put(SIX, "1 2 3 4 5 6");
    assert_eq!(reader.temperature(), Ok(6));
    root.remove(SIX);
    assert_eq!(reader.temperature(), Err(Fault::Absent));
}

#[test]
fn a_bad_temperature_is_never_a_number() {
    let (root, mut reader) = bench();
    for text in [
        "",
        "\n",
        "30123 32100 33789 32456 31500\n",
        "30123 32100 33789 32456 31500 31222 1\n",
        "30123 32100 33789 32456 -274000 31222\n",
        "30123 32100 33789 32456 31500 150001\n",
        "30123 32100 33789 32456 31500 31222",
        "30123 32100 33789 32456 31500 99999999999999999999\n",
        "30123 32100 33789 32456 31500 +31222\n",
        "30123 32100 33789 32456 31500 031222\n",
        "30123 32100 33789 32456 31500 -0\n",
        "30123 32100 33789 32456 31500 -\n",
    ] {
        write(&root, SIX, text.as_bytes());
        assert_eq!(reader.temperature(), Err(Fault::Malformed), "{text:?}");
    }
    write(&root, SIX, &[0xff, 0xfe, b'\n']);
    assert_eq!(reader.temperature(), Err(Fault::Malformed));
    write(&root, SIX, &[b'1'; 1 << 20]);
    assert_eq!(reader.temperature(), Err(Fault::Malformed));
}

#[test]
fn zones_may_move_but_not_repeat() {
    let (root, mut reader) = bench();
    root.remove(ZONE);
    assert_eq!(reader.temperature(), Err(Fault::Absent));
    root.put("sys/class/thermal/thermal_zone7/type", "cpu-thermal");
    root.put(
        "sys/class/thermal/thermal_zone7/opendot_temperatures",
        "1 2 3 4 5 6",
    );
    assert_eq!(reader.temperature(), Ok(6));
    root.put("sys/class/thermal/thermal_zone8/type", "cpu-thermal");
    assert_eq!(reader.temperature(), Err(Fault::Ambiguous));
    assert_eq!(reader.passive_trip(), Err(Fault::Ambiguous));
}

#[test]
fn an_unreadable_file_is_not_absent() {
    let (root, mut reader) = bench();
    root.remove("proc/meminfo");
    fs::create_dir(root.0.join("proc/meminfo")).unwrap();
    assert_eq!(reader.memory(), Err(Fault::Unreadable));
    let path = root.0.join(SIX);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&path).is_err() {
        assert_eq!(reader.temperature(), Err(Fault::Unreadable));
        root.remove(SIX);
        assert_eq!(reader.temperature(), Err(Fault::Absent));
    }
}

#[test]
fn the_lowest_passive_trip_counts() {
    let (root, mut reader) = bench();
    root.put(&format!("{ZONE}/trip_point_2_type"), "passive");
    root.put(&format!("{ZONE}/trip_point_2_temp"), "80000");
    assert_eq!(reader.passive_trip(), Ok(80_000));
    root.put(&format!("{ZONE}/trip_point_2_temp"), "hot");
    assert_eq!(reader.passive_trip(), Err(Fault::Malformed));
}

#[test]
fn throttling_needs_evidence_both_ways() {
    let absent = Err(Fault::Absent);
    assert_eq!(throttled(Ok(0), Ok(true)), Ok(false));
    assert_eq!(throttled(Ok(3), Ok(false)), Ok(true));
    assert_eq!(throttled(absent, Ok(false)), Ok(false));
    assert_eq!(throttled(absent, Ok(true)), absent.map(|_: u32| false));
    assert_eq!(throttled(absent, Err(Fault::Malformed)), Err(Fault::Absent));

    let (root, mut reader) = bench();
    root.put(COOLING, "2");
    assert_eq!(reader.throttled(), Ok(true));
    root.put(COOLING, "two");
    assert_eq!(reader.throttled(), Ok(false));
    root.put(&format!("{POLICY}/scaling_max_freq"), "1500000");
    assert_eq!(reader.throttled(), Err(Fault::Malformed));
}

#[test]
fn odd_frequencies_and_governors_are_malformed() {
    let (root, mut reader) = bench();
    for text in ["0", "-1", "", "4294967296", "1.5", "1 2"] {
        root.put(&format!("{POLICY}/scaling_cur_freq"), text);
        assert_eq!(reader.frequency().current, Err(Fault::Malformed), "{text}");
    }
    root.put(&format!("{POLICY}/scaling_governor"), "\"},{");
    assert_eq!(reader.frequency().governor, Err(Fault::Malformed));
}

#[test]
fn odd_procfs_text_is_malformed() {
    let (root, mut reader) = bench();
    for text in [
        "",
        "0.07 1.23",
        "0.07 1.23 x 1/2 3",
        "0.7 1.23 1.00 1/2 3",
        "-0.07 1.23 1.00 1/2 3",
        "42949673.00 1.00 1.00 1/2 3",
    ] {
        root.put("proc/loadavg", text);
        assert_eq!(reader.load(), Err(Fault::Malformed), "{text}");
    }
    for text in [
        "",
        "12",
        "1.2 3.4",
        "x.00 1.00",
        "99999999999999999999.00 1.00",
    ] {
        root.put("proc/uptime", text);
        assert_eq!(reader.uptime(), Err(Fault::Malformed), "{text}");
    }
    let good = "MemTotal: 10 kB\nMemFree: 2 kB\nMemAvailable: 5 kB";
    root.put("proc/meminfo", good);
    assert!(reader.memory().is_ok());
    for (from, to) in [
        ("MemTotal: 10", "MemTotal: 0"),
        ("MemTotal: 10", "MemTotal: 4"),
        ("MemFree: 2", "MemFree: 11"),
        ("MemFree: 2 kB", "MemFree: 2"),
        ("MemFree: 2", "MemFree: -2"),
        ("MemFree", "MemTotal"),
        ("MemAvailable: 5 kB", "MemAvail"),
    ] {
        root.put("proc/meminfo", &good.replace(from, to));
        assert_eq!(reader.memory(), Err(Fault::Malformed), "{to}");
    }
}

#[test]
fn wifi_is_absent_unless_the_driver_updated_it() {
    let (root, mut reader) = bench();
    let mut signal = |row: &str| {
        root.put("proc/net/wireless", &wireless(row));
        reader.signal(&wlan())
    };
    assert_eq!(signal("wlan0: 0000    0     0     0"), Err(Fault::Absent));
    assert_eq!(signal("wlan1: 0000   58.  -52.  -256"), Err(Fault::Absent));
    assert_eq!(signal("xwlan0: 0000   58.  -52.  -256"), Err(Fault::Absent));
    for row in [
        "wlan0: 0000   71.  -52.  -256",
        "wlan0: 0000   58.    0.  -256",
        "wlan0: 0000   58. -121.  -256",
        "wlan0: 0000   58.  2-5.  -256",
        "wlan0: 0000   -1.  -52.  -256",
        "wlan0: 0000   58.  -52.  -256\nwlan0: 0000   58.  -52.  -256",
    ] {
        assert_eq!(signal(row), Err(Fault::Malformed), "{row}");
    }
    write(&root, "proc/net/wireless", b" wlan0: 0000   58.  -5");
    assert_eq!(reader.signal(&wlan()), Err(Fault::Absent));
    root.put("sys/class/net/wlan0/device/power/runtime_status", "on");
    assert_eq!(reader.runtime_status(&wlan()), Err(Fault::Malformed));
}

#[test]
fn interface_names_stay_one_path_component() {
    for good in ["wlan0", "wl-p1_s0.1", "abcdefghijklmno"] {
        assert_eq!(Interface::new(good).unwrap().name(), good);
    }
    for bad in [
        "",
        ".",
        "..",
        "a/b",
        "../x",
        "a b",
        "wlan0\n",
        "é",
        "abcdefghijklmnop",
    ] {
        assert_eq!(Interface::new(bad), None, "{bad:?}");
    }
}

#[test]
fn every_truncation_and_byte_change_is_survived() {
    let (root, mut reader) = bench();
    let files = [
        SIX,
        "sys/class/thermal/thermal_zone0/trip_point_0_temp",
        "proc/loadavg",
        "proc/meminfo",
        "proc/uptime",
        "proc/net/wireless",
    ];
    let mut looks = 0;
    for path in files {
        let whole = fs::read(root.0.join(path)).unwrap();
        for index in 0..whole.len() {
            write(&root, path, &whole[..index]);
            check(&reader.snapshot(&wlan()));
            for byte in [0, b' ', b'-', b'9', b'\n', 0xff] {
                let mut changed = whole.clone();
                changed[index] = byte;
                write(&root, path, &changed);
                check(&reader.snapshot(&wlan()));
                looks += 1;
            }
        }
        write(&root, path, &whole);
    }
    assert!(looks > 2000, "{looks}");
}

fn check(s: &opendot_peripherals::telemetry::Snapshot) {
    assert!(s.temperature.is_err() || (-20_000..=150_000).contains(&s.temperature.unwrap()));
    if let Ok(m) = s.memory {
        assert!((0.0..=100.0).contains(&m.available_percent()));
    }
    if let Ok(signal) = s.signal {
        assert!((-120..0).contains(&signal.dbm) && signal.link <= 70);
    }
}

#[test]
fn a_pipe_or_a_directory_is_unreadable_and_does_not_block() {
    let (root, mut reader) = bench();
    let path = root.0.join("proc/loadavg");
    fs::remove_file(&path).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(reader.snapshot(&wlan()).load, Err(Fault::Unreadable));
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(reader.snapshot(&wlan()).load, Err(Fault::Unreadable));
}

fn seconds(s: u64) -> Duration {
    Duration::from_secs(s)
}

#[test]
fn heat_soak_needs_time_both_ways() {
    let mut heat = Classifier::default();
    let start = Instant::now();
    assert_eq!(heat.update(start, Some(40_000)), Some(false));
    let hot = start + seconds(10);
    for s in (0..300).step_by(10) {
        assert_eq!(heat.update(hot + seconds(s), Some(60_000)), Some(false));
    }
    assert_eq!(heat.update(hot + seconds(300), Some(55_000)), Some(true));
    let cool = hot + seconds(310);
    for s in (0..600).step_by(10) {
        let warm = if s < 300 { 54_999 } else { 59_999 };
        assert_eq!(heat.update(cool + seconds(s), Some(warm)), Some(true));
    }
    assert_eq!(heat.update(cool + seconds(600), Some(54_999)), Some(false));
}

#[test]
fn a_cool_reading_restarts_the_heat_and_a_warm_one_does_not() {
    let limits = Limits::default();
    let run = |dip: i32| {
        let mut heat = Classifier::new(limits);
        let start = Instant::now();
        heat.update(start, Some(40_000));
        for s in (10..300).step_by(10) {
            heat.update(start + seconds(s), Some(65_000));
        }
        heat.update(start + seconds(300), Some(dip));
        heat.update(start + seconds(310), Some(65_000))
    };
    assert_eq!(run(55_000), Some(true));
    assert_eq!(run(54_999), Some(false));
}

#[test]
fn the_start_is_unknown_until_it_is_clear() {
    let start = Instant::now();
    let mut hot = Classifier::default();
    let mut warm = Classifier::default();
    for s in (0..300).step_by(30) {
        assert_eq!(hot.update(start + seconds(s), Some(70_000)), None);
    }
    assert_eq!(hot.update(start + seconds(300), Some(70_000)), Some(true));
    for s in (0..3600).step_by(30) {
        assert_eq!(warm.update(start + seconds(s), Some(57_000)), None);
    }
    assert_eq!(
        warm.update(start + seconds(3600), Some(54_999)),
        Some(false)
    );
    assert_eq!(Classifier::default().update(start, None), None);
}

#[test]
fn missing_readings_end_in_unknown() {
    let start = Instant::now();
    let mut heat = Classifier::default();
    heat.update(start, Some(40_000));
    assert_eq!(heat.update(start + MAX_GAP, None), Some(false));
    assert_eq!(heat.update(start + MAX_GAP + seconds(1), None), None);
    assert_eq!(heat.update(start + seconds(70), Some(65_000)), None);
}

#[test]
fn throttling_is_held_after_it_was_last_seen() {
    let start = Instant::now();
    let mut held = Held::default();
    let mut at = |s, on| held.update(start + seconds(s), on, THROTTLE_HOLD);
    assert_eq!(at(0, None), None);
    assert_eq!(at(1, Some(false)), Some(false));
    assert_eq!(at(2, Some(true)), Some(true));
    assert_eq!(at(61, Some(false)), Some(true));
    assert_eq!(at(61, None), Some(true));
    assert_eq!(at(62, Some(false)), Some(false));
    assert_eq!(at(63, None), None);
}
