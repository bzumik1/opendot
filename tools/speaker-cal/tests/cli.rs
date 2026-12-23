mod common;

use common::*;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Output},
};

fn run(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_speaker-cal"))
        .args(args)
        .output()
        .unwrap()
}

fn words(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_speaker-cal"))
        .args(args)
        .output()
        .unwrap()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

#[test]
fn the_tool_runs_from_measurement_to_response() {
    let temp = Temp::new("cli");
    let measurement = temp.join("measurement.csv");
    let points = resonances(&[(900.0, 8.0, 2.0), (4_000.0, 5.0, 3.0)]);
    fs::write(&measurement, csv(&points)).unwrap();

    let fitted = run(&[Path::new("fit"), &measurement, Path::new("--measured")]);
    assert_eq!(
        code(&fitted),
        0,
        "{}",
        String::from_utf8_lossy(&fitted.stderr)
    );
    let summary = String::from_utf8_lossy(&fitted.stderr);
    assert!(
        summary.contains("dB RMS") && summary.contains("filters"),
        "{summary}"
    );
    let draft = temp.join("draft");
    fs::write(&draft, &fitted.stdout).unwrap();
    assert!(String::from_utf8_lossy(&fitted.stdout).contains("\npeak "));

    let profile = temp.join("profile");
    let sealed = run(&[Path::new("seal"), &draft, &profile]);
    assert_eq!(code(&sealed), 0);
    assert_eq!(fs::metadata(&profile).unwrap().mode() & 0o7777, 0o600);
    assert!(String::from_utf8_lossy(&sealed.stdout).contains("sha256 "));

    let again = run(&[Path::new("seal"), &draft, &profile]);
    assert_eq!(code(&again), 1);

    let checked = run(&[Path::new("check"), &profile]);
    assert_eq!(code(&checked), 0);
    let verdict = String::from_utf8_lossy(&checked.stdout);
    assert!(verdict.contains("48000 Hz: accepted") && verdict.contains("96000 Hz: accepted"));

    let curve = run(&[
        Path::new("response"),
        &profile,
        Path::new("--percent"),
        Path::new("50"),
    ]);
    assert_eq!(code(&curve), 0);
    let text = String::from_utf8_lossy(&curve.stdout);
    assert!(text.starts_with("hz,equaliser_db,with_high_pass_db\n"));
    assert_eq!(text.lines().count(), 121);

    fs::write(&profile, "damaged").ok();
    assert_eq!(code(&run(&[Path::new("check"), &profile])), 1);
}

#[test]
fn bad_measurements_and_options_fail_clearly() {
    let temp = Temp::new("cli-bad");
    let measurement = temp.join("m.csv");
    fs::write(&measurement, "100,70\n200,abc\n").unwrap();
    let failed = run(&[Path::new("fit"), &measurement, Path::new("--measured")]);
    assert_eq!(code(&failed), 1);
    assert!(String::from_utf8_lossy(&failed.stderr).contains("line 2"));
    assert!(failed.stdout.is_empty());

    let missing = temp.join("missing.csv");
    assert_eq!(
        code(&run(&[Path::new("fit"), &missing, Path::new("--measured")])),
        1
    );

    assert_eq!(code(&words(&[])), 2);
    assert_eq!(code(&words(&["frobnicate"])), 2);
    assert_eq!(code(&words(&["fit"])), 2);
    assert_eq!(
        code(&words(&["fit", "x.csv", "--measured", "--filters", "0"])),
        2
    );
    assert_eq!(
        code(&words(&["fit", "x.csv", "--measured", "--tilt", "1"])),
        2
    );
    assert_eq!(code(&words(&["fit", "x.csv", "--measured", "--tilt"])), 2);
    assert_eq!(code(&words(&["fit", "x.csv", "--measured", "--bogus"])), 2);
    let both = ["fit", "x.csv", "--measured", "--device-local"];
    assert_eq!(code(&words(&both)), 2);
    let neither = run(&[Path::new("fit"), &measurement]);
    assert_eq!(code(&neither), 2);
    assert!(String::from_utf8_lossy(&neither.stderr).contains("--measured or --device-local"));
    assert_eq!(code(&words(&["seal", "one"])), 2);
    assert_eq!(code(&words(&["check"])), 2);
    assert_eq!(code(&words(&["response", "p", "--percent", "0"])), 2);
    let help = words(&[]);
    assert!(String::from_utf8_lossy(&help.stderr).contains("never plays or records"));
}

#[test]
fn device_local_is_kept_out_of_a_checkout_and_out_of_response() {
    let temp = Temp::new("cli-local");
    let measurement = temp.join("m.csv");
    let points = resonances(&[(900.0, 8.0, 2.0)]);
    fs::write(&measurement, csv(&points)).unwrap();
    let fitted = run(&[Path::new("fit"), &measurement, Path::new("--device-local")]);
    assert_eq!(code(&fitted), 0);
    let draft = temp.join("draft");
    fs::write(&draft, &fitted.stdout).unwrap();

    let repo = temp.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let inside = repo.join("profile");
    assert_eq!(code(&run(&[Path::new("seal"), &draft, &inside])), 1);
    assert!(!inside.exists());

    let outside = temp.join("profile");
    let sealed = run(&[Path::new("seal"), &draft, &outside]);
    assert_eq!(code(&sealed), 0);
    assert!(String::from_utf8_lossy(&sealed.stdout).contains("device-local"));
    assert_eq!(code(&run(&[Path::new("response"), &outside])), 1);
    let checked = run(&[Path::new("check"), &outside]);
    assert_eq!(code(&checked), 0);
    assert!(!String::from_utf8_lossy(&checked.stdout).contains("peak"));
}
