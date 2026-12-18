use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_micprobe");

fn synth(scenario: &str, seconds: &str) -> Vec<u8> {
    let out = Command::new(BIN)
        .args(["synth", "--scenario", scenario, "--seconds", seconds])
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

fn analyze(input: &[u8], args: &[&str]) -> (bool, String, String) {
    let mut child = Command::new(BIN)
        .arg("analyze")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input);
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn playback_scenario_reports_layout_and_lags() {
    let bytes = synth("playback", "1");
    assert_eq!(bytes.len(), 96_000 * 6 * 4);
    let (ok, out, _) = analyze(&bytes, &["--mute", "unmuted", "--expect-frames", "96000"]);
    assert!(ok);
    assert!(out.contains("identification=consistent"), "{out}");
    assert!(
        out.contains("sync ref=ch4 mic=ch0 full_rate lag=48 "),
        "{out}"
    );
    assert!(
        out.contains("sync ref=ch4 mic=ch2 voice_16k lag=9 "),
        "{out}"
    );
    assert!(out.contains("missing_frames=0"), "{out}");
    assert!(out.contains("final=open"), "{out}");
}

#[test]
fn default_mute_reading_is_unknown_and_forwards_nothing() {
    let (ok, out, _) = analyze(&synth("idle", "0.5"), &[]);
    assert!(ok);
    assert!(out.contains("identification=unverifiable"));
    assert!(out.contains("gate reading=Unknown open_frames=0 "), "{out}");
    assert!(out.contains("final=closed:unknown"), "{out}");
}

#[test]
fn dropout_and_trailing_bytes_are_reported() {
    let mut bytes = synth("dropout", "1");
    bytes.extend_from_slice(&[0; 7]);
    let (ok, out, _) = analyze(&bytes, &["--sku", "ak5704"]);
    assert!(ok);
    assert!(
        out.contains("dropout start=48000 len=960 at_end=false"),
        "{out}"
    );
    assert!(out.contains("trailing_bytes=7"), "{out}");
}

#[test]
fn input_longer_than_the_limit_is_refused() {
    let (ok, _, err) = analyze(&synth("idle", "1"), &["--max-seconds", "0.5"]);
    assert!(!ok);
    assert!(err.contains("exceeds --max-seconds"));
}

#[test]
fn bad_options_are_refused() {
    let (ok, _, err) = analyze(&[], &["--mute", "maybe"]);
    assert!(!ok);
    assert!(err.contains("unknown mute reading"));
}
