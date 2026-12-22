mod common;

use acoustic_emi_diag::{input::Format, json::Json};
use common::*;
use std::{
    env, fs,
    process::{Command, Output},
};

const RATE: u32 = 16_000;
const SAFE: &str = "\
Safe Mode Switch min=0 max=1 values=1
Digital Volume min=0 max=67 values=40
Speaker Volume min=0 max=1 values=0
Ramp Up Switch min=0 max=1 values=1
Ramp Down Switch min=0 max=1 values=1
";

fn run(arguments: &[&str]) -> Output {
    let tool = env!("CARGO_BIN_EXE_acoustic-emi-diag");
    let mut command = match env::var("ACOUSTIC_TEST_RUNNER") {
        Ok(runner) => {
            let mut command = Command::new(runner);
            command.arg(tool);
            command
        }
        Err(_) => Command::new(tool),
    };
    command.args(arguments).output().unwrap()
}

#[track_caller]
fn good(arguments: &[&str]) -> String {
    let output = run(arguments);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!((output.status.code(), error.as_str()), (Some(0), ""));
    String::from_utf8(output.stdout).unwrap()
}

#[track_caller]
fn bad(arguments: &[&str], why: &str) {
    let output = run(arguments);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!((output.status.code(), output.stdout.len()), (Some(2), 0));
    assert!(error.contains(why), "{error}");
}

fn at<'a>(json: &'a Json, path: &str) -> &'a Json {
    path.split('.').fold(json, |json, key| match json {
        Json::List(items) => &items[key.parse::<usize>().unwrap()],
        _ => json.get(key).unwrap_or_else(|| panic!("{path}: {key}")),
    })
}

fn number(json: &Json, path: &str) -> f64 {
    at(json, path).number().unwrap_or_else(|| panic!("{path}"))
}

fn hum_and_pulses(seed: u64) -> Vec<f64> {
    let mut samples = noise(RATE, 6.0, -80.0, seed);
    add_sine(&mut samples, RATE, 50.0, -60.0);
    for number in 0..50 {
        let at = 500 + (f64::from(number) * 0.1024 * f64::from(RATE)).round() as usize;
        samples[at] += 0.05;
    }
    samples
}

#[test]
fn json_has_every_metric() {
    let folder = Folder::new();
    let channels = [hum_and_pulses(1), silence(RATE, 6.0)];
    let capture = folder.file("private-name.wav", wav(Format::S32, RATE, &channels));
    let quiet = [noise(RATE, 6.0, -86.0, 2), silence(RATE, 6.0)];
    let baseline = folder.file("base.wav", wav(Format::S32, RATE, &quiet));
    let controls = folder.file("controls", SAFE);
    let telemetry = folder.file(
        "telemetry",
        r#"{"cpu":{"headroom_millidegrees":51500,"throttled":false}}"#,
    );
    let text = good(&[
        shown(&capture),
        "--json",
        "--sensitivity",
        "-26",
        "--baseline",
        shown(&baseline),
        "--amp-controls",
        shown(&controls),
        "--telemetry",
        shown(&telemetry),
    ]);
    assert!(!text.contains("private") && !text.contains(shown(&folder.0)));
    assert_eq!(text.lines().count(), 1);
    let json = Json::parse(&text).unwrap();
    assert_eq!(at(&json, "capture.format"), &Json::Text("S32_LE".into()));
    assert_eq!(number(&json, "capture.frames"), 96_000.0);
    assert_eq!(number(&json, "capture.seconds"), 6.0);
    near(number(&json, "channels.0.noise_floor_dbfs"), -53.85, 0.1);
    let dba = number(&json, "channels.0.a_weighted_dbfs") + 26.0 + 94.0;
    near(number(&json, "channels.0.estimated_dba"), dba, 0.06);
    assert_eq!(at(&json, "channels.0.hum.0.present"), &Json::Bool(true));
    near(number(&json, "channels.0.hum.0.frequency_hz"), 50.0, 0.02);
    near(
        number(&json, "channels.0.hum.0.harmonics_dbfs.0"),
        -60.0,
        0.1,
    );
    assert_eq!(at(&json, "channels.0.hum.0.harmonics_dbfs.1"), &Json::Null);
    assert_eq!(at(&json, "channels.0.hum.1.present"), &Json::Bool(false));
    assert_eq!(at(&json, "channels.0.hum.1.total_dbfs"), &Json::Null);
    assert_eq!(number(&json, "channels.0.impulses.events"), 50.0);
    near(number(&json, "channels.0.impulses.period_ms"), 102.4, 0.02);
    assert_eq!(
        at(&json, "channels.0.impulses.matches_beacon_interval"),
        &Json::Bool(true)
    );
    let change = "channels.0.change_from_baseline";
    near(
        number(&json, &format!("{change}.noise_floor_db")),
        32.15,
        0.2,
    );
    near(
        number(&json, &format!("{change}.impulses_per_second")),
        50.0 / 6.0,
        0.001,
    );
    assert_eq!(number(&json, "channels.0.clipping.samples"), 0.0);

    assert_eq!(at(&json, "channels.1.digital_silence"), &Json::Bool(true));
    for key in [
        "noise_floor_dbfs",
        "a_weighted_dbfs",
        "estimated_dba",
        "peak_dbfs",
    ] {
        assert_eq!(at(&json, &format!("channels.1.{key}")), &Json::Null);
    }
    assert_eq!(
        at(&json, "max98396.settings"),
        &Json::Text("within limits".into())
    );
    assert_eq!(number(&json, "max98396.digital_volume"), 40.0);
    assert_eq!(at(&json, "max98396.chip_temperature"), &Json::Null);
    assert_eq!(number(&json, "soc.thermal_headroom_celsius"), 51.5);
    assert_eq!(at(&json, "soc.throttled"), &Json::Bool(false));
}

#[test]
fn missing_context_is_null_or_not_supplied() {
    let folder = Folder::new();
    let capture = folder.file(
        "a.wav",
        wav(Format::S16, RATE, &[noise(RATE, 2.0, -50.0, 3)]),
    );
    let json = Json::parse(&good(&[shown(&capture), "--json"])).unwrap();
    for path in [
        "channels.0.estimated_dba",
        "channels.0.change_from_baseline",
        "channels.0.impulses.period_ms",
        "channels.0.impulses.excess_db",
        "max98396.safe_mode",
        "soc.thermal_headroom_celsius",
        "soc.throttled",
    ] {
        assert_eq!(at(&json, path), &Json::Null, "{path}");
    }
    assert_eq!(
        at(&json, "max98396.settings"),
        &Json::Text("not supplied".into())
    );
    let text = good(&[shown(&capture)]);
    for line in [
        "no estimate without --sensitivity",
        "50 Hz hum             not found",
        "MAX98396 settings: not supplied",
        "MAX98396 temperature: not measured",
        "SoC thermal headroom: not supplied, throttled: not supplied",
    ] {
        assert!(text.contains(line), "{text}");
    }
    assert!(!text.contains("NaN") && !text.contains("inf"));
}

#[test]
fn the_human_output_names_what_was_found() {
    let folder = Folder::new();
    let channels = [hum_and_pulses(4), silence(RATE, 6.0)];
    let bytes = interleave(Format::S24Packed, &channels);
    let capture = folder.file("a.raw", bytes);
    let raw = [
        "--raw",
        "S24_3LE",
        "--rate",
        "16000",
        "--channels",
        "2",
        shown(&capture),
    ];
    let text = good(&raw);
    for part in [
        "S24_3LE at 16000 Hz, 2 channels, 6.000 s",
        "channel 0",
        "50 Hz hum             -59.9",
        "60 Hz hum             not found",
        "50 (8.333 per second), 0 longer than 50 ms",
        "like the Wi-Fi beacon interval",
        "channel 1\n  digital silence",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    let one = good(&[&raw[..], &["--channel", "1"]].concat());
    assert!(one.contains("channel 1") && !one.contains("channel 0"));
}

#[test]
fn an_amplifier_outside_the_limits_ends_with_1() {
    let folder = Folder::new();
    let capture = folder.file(
        "a.wav",
        wav(Format::S16, RATE, &[noise(RATE, 2.0, -50.0, 5)]),
    );
    let loud = SAFE.replace("max=67 values=40", "max=127 values=90");
    let controls = folder.file("controls", loud);
    let output = run(&[shown(&capture), "--amp-controls", shown(&controls)]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(text.contains("outside limits") && text.contains("90 OUTSIDE"));
}

#[test]
fn the_report_is_what_the_agent_reads() {
    let folder = Folder::new();
    let channels = [noise(RATE, 4.0, -72.0, 6), silence(RATE, 4.0)];
    let capture = folder.file("a.wav", wav(Format::S32, RATE, &channels));
    let report = folder.0.join("noise");
    let base = [shown(&capture), "--report", shown(&report)];
    let time = ["--captured-at", "1766400000"];
    bad(&base, "need each other");
    bad(&[&base[..1], &time].concat(), "need each other");
    bad(&[&base[..], &time].concat(), "needs one channel");
    bad(
        &[&base[..], &time, &["--channel", "1"]].concat(),
        "no noise floor",
    );
    assert_eq!(folder.names(), ["a.wav"]);

    for _ in 0..2 {
        good(&[&base[..], &time, &["--channel", "0"]].concat());
        let text = fs::read_to_string(&report).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let floor = lines[0].strip_prefix("noise_floor_dbfs = ").unwrap();
        near(floor.parse().unwrap(), -72.0, 0.1);
        assert_eq!(lines[1..], ["measured_at = 1766400000"]);
        assert!(text.ends_with('\n') && text.len() <= 256);
        assert_eq!(folder.names(), ["a.wav", "noise"]);
    }

    let staged = folder.file("noise.new", "mine");
    bad(
        &[&base[..], &time, &["--channel", "0"]].concat(),
        "ending in .new",
    );
    assert_eq!(fs::read_to_string(staged).unwrap(), "mine");
}

#[test]
fn a_floor_above_full_scale_is_not_reported() {
    let folder = Folder::new();
    let square = (0..RATE * 2).map(|n| if n % 16 < 8 { 0.99 } else { -0.99 });
    let capture = folder.file("a.wav", wav(Format::S16, RATE, &[square.collect()]));
    let report = folder.0.join("noise");
    let arguments = [
        shown(&capture),
        "--captured-at",
        "1",
        "--report",
        shown(&report),
    ];
    bad(&arguments, "no noise floor");
    assert!(!report.exists());
}

#[test]
fn wrong_arguments_are_refused() {
    let folder = Folder::new();
    let samples = [noise(RATE, 2.0, -50.0, 7)];
    let capture = folder.file("a.wav", wav(Format::S16, RATE, &samples));
    let other = folder.file("b.wav", wav(Format::S32, RATE, &samples));
    let large = folder.file("large", vec![b' '; 65_537]);
    let binary = folder.file("binary", [0xff, 0xfe]);
    let (capture, other) = (shown(&capture), shown(&other));
    bad(&[], "no capture");
    bad(&[capture, other], "only one capture");
    bad(&[capture, "--loud"], "unknown option");
    bad(&[capture, "--json", "--json"], "given twice");
    bad(&[capture, "--channel"], "needs a value");
    for value in ["-1", "x", "65536", ""] {
        bad(&[capture, "--channel", value], "wrong value");
    }
    bad(&[capture, "--channel", "1"], "no such channel");
    bad(&[capture, "--channel", "65535"], "no such channel");
    for value in ["NaN", "1", "-121", "inf"] {
        bad(&[capture, "--sensitivity", value], "-120 to 0");
    }
    bad(&[capture, "--raw", "MP3"], "unknown format");
    bad(&[capture, "--raw", "S16_LE"], "need each other");
    bad(&[capture, "--baseline", other], "another format");
    for option in ["--amp-controls", "--telemetry"] {
        bad(&[capture, option, shown(&large)], "too large");
        bad(&[capture, option, shown(&binary)], "cannot read");
        bad(&[capture, option, shown(&folder.0)], "regular file");
    }
    assert!(good(&["--help"]).starts_with("Usage: acoustic-emi-diag"));
}
