use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_micprobe");

fn micprobe() -> Command {
    match std::env::var_os("MICPROBE_TEST_RUNNER") {
        Some(runner) => {
            let mut command = Command::new(runner);
            command.arg(BIN);
            command
        }
        None => Command::new(BIN),
    }
}

fn synth(scenario: &str, seconds: &str) -> Vec<u8> {
    let out = micprobe()
        .args(["synth", "--scenario", scenario, "--seconds", seconds])
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

fn analyze(input: &[u8], args: &[&str]) -> (bool, String, String) {
    let mut child = micprobe()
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
    assert!(
        out.contains("identification=unverifiable converter=consistent reference=live-unproven"),
        "{out}"
    );
    assert!(
        out.contains("reference_proof=unproven origin=unattributed echo_compatible=ch4 "),
        "{out}"
    );
    assert!(out.contains("mic_order=assumed"), "{out}");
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
    assert!(out.contains("analysis=pre-gate"));
    assert!(out.contains("gate reading=Unknown open_frames=0 "), "{out}");
    assert!(out.contains("final=closed:unknown"), "{out}");
}

#[test]
fn dropout_and_trailing_bytes_are_reported_and_close_the_gate() {
    let mut bytes = synth("dropout", "1");
    bytes.extend_from_slice(&[0; 7]);
    let mut child = micprobe()
        .args(["analyze", "--sku", "ak5704", "--mute", "unmuted"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(&bytes);
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("partial frame of 7 bytes")
    );
    assert!(
        text.contains("zero_run kind=dropout start=48000 len=960 at_end=false"),
        "{text}"
    );
    assert!(
        text.contains("input=truncated trailing_bytes=7 gate=forced-closed"),
        "{text}"
    );
    assert!(text.contains("final=closed:fault"), "{text}");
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

fn mute(args: &[&str]) -> (bool, String, String) {
    let out = micprobe().arg("mute").args(args).output().unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn mute_needs_an_explicit_input_and_valid_options() {
    let (ok, _, err) = mute(&["--polarity", "maybe"]);
    assert!(!ok);
    assert!(err.contains("unknown polarity"));
    let (ok, _, err) = mute(&["--input", "/x", "--samples", "0"]);
    assert!(!ok);
    assert!(err.contains("--samples"));
    let (ok, _, err) = mute(&["--input", "/x", "--source", "maybe"]);
    assert!(!ok);
    assert!(err.contains("unknown source"));
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn mute_events_diagnostic_reports_unknown_for_inputs_it_cannot_use() {
    let (ok, _, err) = mute(&["--source", "events"]);
    assert!(!ok);
    assert!(err.contains("explicit --input"));
    for (input, status) in [
        ("/nonexistent/event9", "open-failed:NotFound"),
        ("/dev/null", "capability-failed"),
    ] {
        let (ok, out, _) = mute(&["--source", "events", "--input", input]);
        assert!(ok);
        assert!(
            out.contains(&format!("readings=[Unknown] raw=none status={status}")),
            "{out}"
        );
        assert!(out.contains("failures=1"), "{out}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn mute_diagnostic_reports_unknown_for_inputs_it_cannot_use() {
    let (ok, _, err) = mute(&[]);
    assert!(!ok);
    assert!(err.contains("explicit --input"));
    let (ok, out, _) = mute(&[
        "--input",
        "/nonexistent/event9",
        "--samples",
        "2",
        "--interval-ms",
        "1",
        "--polarity",
        "set-is-muted",
    ]);
    assert!(ok);
    assert!(
        out.contains("sample=0 reading=Unknown raw=none status=open-failed:NotFound"),
        "{out}"
    );
    assert!(out.contains("sample=1 reading=Unknown"), "{out}");
    assert!(out.contains("opens=0 failures=2"), "{out}");
    let (ok, out, _) = mute(&["--input", "/dev/null"]);
    assert!(ok);
    assert!(out.contains("polarity=unverified"), "{out}");
    assert!(
        out.contains("reading=Unknown raw=none status=capability-failed"),
        "{out}"
    );
}

#[cfg(not(target_os = "linux"))]
#[test]
fn mute_diagnostic_is_linux_only() {
    let (ok, _, err) = mute(&["--input", "/dev/null"]);
    assert!(!ok);
    assert!(err.contains("needs Linux"));
}

#[test]
fn the_direct_source_takes_no_polarity_and_has_a_highest_rate() {
    let direct = ["--source", "direct", "--input", "/dev/null"];
    let (ok, _, err) = mute(&[&direct[..], &["--polarity", "set-is-muted"]].concat());
    assert!(!ok);
    assert!(err.contains("takes no --polarity"));
    let (ok, _, err) = mute(&[&direct[..], &["--interval-ms", "19"]].concat());
    assert!(!ok);
    assert!(err.contains("at least 20"));
    let (ok, _, err) = mute(&["--input", "/dev/null", "--cpld", "/sys"]);
    assert!(!ok);
    assert!(err.contains("--cpld belongs"));
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn the_direct_source_reports_faults_and_exits_4() {
    let (ok, _, err) = mute(&["--source", "direct", "--input", "/dev/null"]);
    assert!(!ok);
    assert!(err.contains("explicit --cpld"));
    let out = micprobe()
        .args(["mute", "--source", "direct", "--input", "/dev/null"])
        .args(["--cpld", "/sys/bus/i2c/devices/none"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("line=none status=open-failed:errno-2"),
        "{text}"
    );
    assert!(
        text.contains("irq_faults=unknown gpio_fault=unknown"),
        "{text}"
    );
    assert!(text.contains("checked_raw=unknown"), "{text}");
    assert!(text.contains("health=unknown"), "{text}");
    assert!(text.contains("health_failures=1"), "{text}");
    assert!(text.contains("compare=no-direct"), "{text}");
    assert!(text.contains("faults=1 agree=0"), "{text}");
    assert!(text.contains("evdev_lost=1 end=no-direct"), "{text}");
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn events_once_stops_on_the_first_failed_poll() {
    for (input, opens) in [("/nonexistent/event9", 0), ("/dev/null", 1)] {
        let out = micprobe()
            .args([
                "mute",
                "--source",
                "events-once",
                "--input",
                input,
                "--samples",
                "50",
                "--interval-ms",
                "0",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(4));
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains("polarity=unverified source=events-once state=kernel-cache"));
        assert!(text.contains("sample=0 readings=[Unknown] raw=none"));
        assert!(!text.contains("sample=1"));
        assert!(text.ends_with(&format!("opens={opens} failures=1\n")));
    }
}

#[test]
fn events_once_refuses_verified_polarity() {
    for polarity in ["set-is-muted", "set-is-unmuted"] {
        let (ok, out, err) = mute(&["--source", "events-once", "--polarity", polarity]);
        assert!(!ok && out.is_empty() && err.contains("unverified"));
    }
}

#[test]
fn events_presses_refuses_verified_polarity() {
    for polarity in ["set-is-muted", "set-is-unmuted"] {
        let (ok, out, err) = mute(&["--source", "events-presses", "--polarity", polarity]);
        assert!(!ok && out.is_empty() && err.contains("unverified"));
    }
}

#[test]
fn events_presses_has_a_fixed_schedule() {
    for option in [
        ["--samples", "10"],
        ["--samples", "300"],
        ["--interval-ms", "0"],
        ["--interval-ms", "100"],
    ] {
        let (ok, out, err) = mute(&["--source", "events-presses", option[0], option[1]]);
        assert!(!ok && out.is_empty() && err.contains("fixed at 300 samples every 100 ms"));
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn events_presses_needs_an_explicit_input() {
    let (ok, out, err) = mute(&["--source", "events-presses"]);
    assert!(!ok && out.is_empty() && err.contains("explicit --input"));
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn events_presses_stops_on_the_first_failed_poll() {
    for (input, opens) in [("/nonexistent/event9", 0), ("/dev/null", 1)] {
        let out = micprobe()
            .args(["mute", "--source", "events-presses", "--input", input])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(4));
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains(
            "polarity=unverified source=events-presses state=kernel-cache samples=300 interval_ms=100"
        ));
        assert!(text.contains("sample=0 readings=[Unknown] raw=none"));
        assert!(!text.contains("sample=1"));
        assert!(text.ends_with(&format!("opens={opens} failures=1\n")));
    }
}

fn run_command(command: &str, args: &[&str]) -> (Option<i32>, Vec<u8>, String) {
    let out = micprobe()
        .arg(command)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        out.status.code(),
        out.stdout,
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn events_presses_belongs_exclusively_to_mute() {
    let extras: [&[&str]; 3] = [&[], &["--samples", "5"], &["--polarity", "set-is-muted"]];
    for command in ["analyze", "synth"] {
        for extra in extras {
            let args = [&["--source", "events-presses"][..], extra].concat();
            let (code, out, err) = run_command(command, &args);
            assert_eq!(code, Some(2), "{command} {args:?}");
            assert!(out.is_empty(), "{command} {args:?}");
            assert!(
                err.contains("--source events-presses belongs to mute"),
                "{command} {args:?}: {err}"
            );
        }
    }
}

#[test]
fn events_presses_cannot_be_combined_with_another_source() {
    for sources in [
        ["events-presses", "poll"],
        ["events-presses", "events"],
        ["events-presses", "events-presses"],
        ["poll", "events-presses"],
        ["events", "events-presses"],
        ["direct", "events-presses"],
    ] {
        let args = [
            "--source",
            sources[0],
            "--source",
            sources[1],
            "--input",
            "/dev/null",
        ];
        let (code, out, err) = run_command("mute", &args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(out.is_empty(), "{args:?}");
        assert!(
            err.contains("--source events-presses cannot be combined with another --source"),
            "{args:?}: {err}"
        );
    }
}

#[test]
fn other_sources_keep_accepting_repeated_flags_and_unrelated_commands() {
    let (code, _, _) = run_command("synth", &["--source", "poll", "--seconds", "0.1"]);
    assert_eq!(code, Some(0));
    let (ok, _, _) = analyze(&synth("idle", "0.5"), &["--source", "events"]);
    assert!(ok);
    let (code, _, err) = run_command(
        "mute",
        &[
            "--source",
            "events",
            "--source",
            "direct",
            "--input",
            "/dev/null",
        ],
    );
    assert_eq!(code, Some(2));
    assert!(
        err.contains("explicit --cpld") || err.contains("needs Linux"),
        "{err}"
    );
}
