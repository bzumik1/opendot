use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_opendot-data-save"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(input);
    drop(stdin);
    child.wait_with_output().unwrap()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

fn one_line(output: &Output) {
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(text.starts_with("opendot-data-save: "), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
}

#[test]
fn usage_errors_exit_2() {
    for args in [
        &[][..],
        &["name", "name"],
        &["--other"],
        &["../name"],
        &["wpa_supplicant.conf"],
        &[""],
        &["--skip-marker"],
        &["--skip-marker", "other"],
        &["--skip-marker", ""],
        &["--skip-marker", "set", "clear"],
        &["--wipe-userdata", "now"],
        &["--wipe"],
    ] {
        let output = run(args, b"x");
        assert_eq!(code(&output), 2, "{args:?}");
        assert!(output.stdout.is_empty());
        one_line(&output);
    }
}

#[test]
fn invalid_sizes_exit_2() {
    assert_eq!(code(&run(&["name"], b"")), 2);
    assert_eq!(code(&run(&["name"], &[b'x'; 65])), 2);
    assert_eq!(code(&run(&["api.key"], &[b'x'; 257])), 2);
    assert_eq!(code(&run(&["ha-ca.pem"], &vec![b'x'; 65537])), 2);
}

#[test]
fn a_host_without_the_userdata_volume_exits_3_and_prints_no_content() {
    let output = run(&["api.key"], b"topsecret");
    assert_eq!(code(&output), 3);
    assert!(output.stdout.is_empty());
    one_line(&output);
    assert!(!String::from_utf8_lossy(&output.stderr).contains("topsecret"));
    for flag in ["--prepare", "--check"] {
        let output = run(&[flag], b"");
        assert_eq!(code(&output), 3, "{flag}");
        assert!(output.stdout.is_empty());
        one_line(&output);
    }
}

#[test]
fn a_host_without_the_cache_volume_exits_1_for_the_skip_marker() {
    for verb in ["set", "clear", "show"] {
        let output = run(&["--skip-marker", verb], b"");
        assert_eq!(code(&output), 1, "{verb}");
        assert!(output.stdout.is_empty());
        one_line(&output);
    }
}

#[test]
fn a_host_without_the_userdata_volume_exits_1_for_the_wipe() {
    let output = run(&["--wipe-userdata"], b"");
    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty());
    one_line(&output);
}
