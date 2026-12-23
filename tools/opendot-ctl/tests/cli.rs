// SPDX-License-Identifier: MIT OR Apache-2.0
use ed25519_dalek::{Signer, SigningKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
};

const COMMANDS: [&str; 6] = [
    "doctor",
    "verify-package",
    "status",
    "diagnostics",
    "improv",
    "recovery-guide",
];

const REPORT: &str = include_str!("report.txt");

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("opendot-ctl-test-{}-{n}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> String {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn text(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn program() -> Command {
    Command::new(env!("CARGO_BIN_EXE_opendot-ctl"))
}

fn finish(mut command: Command, input: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

fn run(args: &[&str]) -> Output {
    run_with(args, "")
}

fn run_with(args: &[&str], input: &str) -> Output {
    let mut command = program();
    command.args(args);
    finish(command, input)
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap()
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

fn json(output: &Output) -> Value {
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["tool"], "opendot-ctl");
    assert_eq!(value["schema"], 1);
    assert_eq!(value["ok"], code(output) == 0);
    assert_eq!(value["result"].is_null(), !value["error"].is_null());
    value
}

fn sha(bytes: &[u8]) -> String {
    opendot_ctl::hex(&Sha256::digest(bytes))
}

fn fit(seed: u8) -> Vec<u8> {
    let mut bytes = vec![seed; 200];
    bytes[..4].copy_from_slice(&[0xd0, 0x0d, 0xfe, 0xed]);
    bytes[4..8].copy_from_slice(&200u32.to_be_bytes());
    bytes
}

fn squashfs(seed: u8) -> Vec<u8> {
    let mut bytes = vec![seed; 4096];
    bytes[..4].copy_from_slice(b"hsqs");
    bytes[40..48].copy_from_slice(&4000u64.to_le_bytes());
    bytes
}

fn package(temp: &Temp) {
    let mut sums = String::new();
    for (version, seed) in [("0.1.0", 1), ("0.2.0", 2)] {
        let system = squashfs(seed);
        let manifest = format!(
            "format 1\nslot-policy uboot\nbytes 4096\nsha256 {}\n",
            sha(&system)
        );
        for (name, bytes) in [
            (
                "ORIGIN",
                format!("commit {}\n", "a1".repeat(20)).into_bytes(),
            ),
            ("cannoli-612-Image", vec![seed; 64]),
            ("cannoli-612.itb", fit(seed)),
            ("mt8519-amazon-cannoli-ro.dtb", vec![seed; 64]),
            ("system-cannoli-base.manifest", manifest.into_bytes()),
            ("system-cannoli-base.sqfs", system),
        ] {
            let name = format!("{version}/{name}");
            sums += &format!("{}  ./{name}\n", sha(&bytes));
            temp.write(&name, bytes);
        }
    }
    temp.write("SHA256SUMS", sums);
}

fn approved(temp: &Temp) -> String {
    let (fit, system) = (fit(1), squashfs(1));
    let body = format!(
        "opendot-ota-approved 2\nsequence 1\nbuild 0.1.0 {} {} {} {}\n",
        fit.len(),
        sha(&fit),
        system.len(),
        sha(&system)
    );
    let key = SigningKey::from_bytes(&[3; 32]);
    let message = [b"opendot approved builds 1\0", body.as_bytes()].concat();
    let signature = opendot_ctl::hex(&key.sign(&message).to_bytes());
    temp.write("approved", format!("{body}signature {signature}\n"));
    temp.write("report", "text");
    temp.write(&format!("builds/{}.itb", sha(&fit)), &fit);
    temp.write(&format!("builds/{}.sqfs", sha(&system)), &system);
    opendot_ctl::hex(key.verifying_key().as_bytes())
}

#[test]
fn help_and_version_work_for_every_command() {
    for args in [&["--help"][..], &["-h"], &["help"]] {
        let output = run(args);
        assert_eq!(code(&output), 0);
        for command in COMMANDS {
            assert!(stdout(&output).contains(command));
        }
    }
    for command in COMMANDS {
        let direct = run(&[command, "--help"]);
        assert_eq!(code(&direct), 0);
        assert!(stdout(&direct).contains("Usage: opendot-ctl"));
        assert_eq!(stdout(&run(&["help", command])), stdout(&direct));
        let value = json(&run(&[command, "--help", "--json"]));
        assert_eq!(value["command"], "help");
        assert_eq!(value["result"]["topic"], command);
    }
    let version = json(&run(&["--version", "--json"]));
    assert_eq!(version["result"]["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn wrong_use_exits_with_2_and_says_what_to_try() {
    for args in [
        &[][..],
        &["nonsense"],
        &["help", "nonsense"],
        &["doctor", "extra"],
        &["doctor", "--nonsense"],
        &["status"],
        &["status", "--file", "a", "--ssh", "b"],
        &["status", "--file"],
        &["status", "--ssh", "-oProxyCommand=x"],
        &["status", "--http", "https://device.example/"],
        &["verify-package"],
        &["verify-package", ".", "--approver-key", "12"],
        &["improv"],
        &["improv", "parse", "nonsense", "00"],
        &["improv", "wifi", "--ssid", "x"],
        &["recovery-guide", "--section", "nonsense"],
        &["recovery-guide", "--list", "--section", "rules"],
    ] {
        let output = run(args);
        assert_eq!(code(&output), 2, "{args:?}");
        assert!(stderr(&output).contains("Try: opendot-ctl "), "{args:?}");
        assert!(output.stdout.is_empty());
        let with_json = run(&[args, &["--json"]].concat());
        assert_eq!(json(&with_json)["error"]["kind"], "usage", "{args:?}");
    }
}

#[test]
fn doctor_reports_this_computer() {
    let output = run(&["doctor", "--json"]);
    let value = json(&output);
    assert!(!value["result"]["findings"].as_array().unwrap().is_empty());
    let rules = run(&["doctor", "--udev-rules"]);
    assert_eq!(code(&rules), 0);
    assert_eq!(stdout(&rules), include_str!("../src/70-opendot.rules"));
}

#[test]
fn a_release_package_verifies() {
    let temp = Temp::new();
    package(&temp);
    let output = run(&["verify-package", temp.text(), "--json"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    let result = &json(&output)["result"];
    assert_eq!(result["kind"], "release");
    assert_eq!(result["approval_signature"], "none");
    assert_eq!(result["builds"].as_array().unwrap().len(), 2);
    let human = run(&["verify-package", temp.text()]);
    assert!(stdout(&human).contains("no signature was checked"));
}

#[test]
fn a_damaged_release_package_is_refused() {
    type Damage = fn(&Temp);
    let cases: [(&str, Damage); 7] = [
        ("changed", |t| {
            t.write("0.1.0/cannoli-612-Image", "other");
        }),
        ("added file", |t| {
            t.write("0.1.0/extra", "");
        }),
        ("added at the top", |t| {
            t.write("notes.txt", "");
        }),
        ("removed file", |t| {
            fs::remove_file(t.path("0.1.0/ORIGIN")).unwrap()
        }),
        ("removed version", |t| {
            fs::remove_dir_all(t.path("0.2.0")).unwrap()
        }),
        ("empty list", |t| {
            t.write("SHA256SUMS", "");
        }),
        ("escaping list", |t| {
            t.write("SHA256SUMS", format!("{}  ../x\n", "0".repeat(64)));
        }),
    ];
    for (name, damage) in cases {
        let temp = Temp::new();
        package(&temp);
        damage(&temp);
        let output = run(&["verify-package", temp.text()]);
        assert_eq!(code(&output), 1, "{name}");
        assert!(stdout(&output).contains("Result: NOT GOOD"), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn links_in_a_package_are_refused() {
    let temp = Temp::new();
    package(&temp);
    let target = temp.write("target", fs::read(temp.path("0.1.0/ORIGIN")).unwrap());
    let origin = temp.path("0.1.0/ORIGIN");
    fs::remove_file(&origin).unwrap();
    std::os::unix::fs::symlink(target, origin).unwrap();
    assert_eq!(code(&run(&["verify-package", temp.text()])), 1);
}

#[test]
fn an_approved_package_needs_the_right_key() {
    let temp = Temp::new();
    let key = approved(&temp);
    let check = |args: &[&str]| {
        let output = run(&[&["verify-package", temp.text(), "--json"], args].concat());
        let state = json(&output)["result"]["approval_signature"].clone();
        (code(&output), state.as_str().unwrap().to_owned())
    };
    assert_eq!(check(&[]), (0, "not-checked".into()));
    assert_eq!(check(&["--approver-key", &key]), (0, "valid".into()));
    let keys = Temp::new();
    let file = keys.write("approver.pub", format!("{key}\n"));
    assert_eq!(check(&["--approver-key-file", &file]), (0, "valid".into()));
    let other = opendot_ctl::hex(SigningKey::from_bytes(&[4; 32]).verifying_key().as_bytes());
    assert_eq!(check(&["--approver-key", &other]), (1, "invalid".into()));

    let name = format!("builds/{}.itb", sha(&fit(1)));
    temp.write(&name, fit(9));
    assert_eq!(check(&["--approver-key", &key]).0, 1);
}

#[test]
fn a_build_directory_is_checked_against_its_flat_list() {
    let temp = Temp::new();
    let system = squashfs(1);
    let manifest = format!(
        "format 1\nslot-policy uboot\nbytes 4096\nsha256 {}\n",
        sha(&system)
    );
    let mut sums = String::new();
    for (name, bytes) in [
        ("cannoli-612-Image", vec![1; 64]),
        ("mt8519-amazon-cannoli-ro.dtb", vec![2; 64]),
        ("mt8519-amazon-cannoli-ram.dtb", vec![3; 64]),
        ("system-cannoli-base.sqfs", system),
        ("system-cannoli-base.manifest", manifest.into_bytes()),
    ] {
        sums += &format!("{}  {name}\n", sha(&bytes));
        temp.write(name, bytes);
    }
    temp.write("SHA256SUMS", &sums);
    temp.write("rootfs.tar", "other output");
    let check = || {
        let output = run(&["verify-package", temp.text(), "--json"]);
        (code(&output), json(&output)["result"]["kind"].clone())
    };
    assert_eq!(check(), (0, "build".into()));
    assert!(stdout(&run(&["verify-package", temp.text()])).contains("rootfs.tar"));
    temp.write("mt8519-amazon-cannoli-ram.dtb", "changed");
    assert_eq!(check(), (1, "build".into()));
    fs::remove_file(temp.path("mt8519-amazon-cannoli-ram.dtb")).unwrap();
    assert_eq!(check(), (1, "build".into()));
    temp.write("SHA256SUMS", sums.replace("cannoli-612-Image", "../x"));
    assert_eq!(check(), (1, "build".into()));
}

#[test]
fn a_directory_that_is_no_package_is_an_error() {
    let temp = Temp::new();
    let output = run(&["verify-package", temp.text(), "--json"]);
    assert_eq!(code(&output), 3);
    assert_eq!(json(&output)["error"]["kind"], "failed");
    assert_eq!(code(&run(&["verify-package", "/nonexistent/x"])), 3);
}

#[test]
fn status_reads_a_saved_report() {
    let temp = Temp::new();
    let file = temp.write("report.txt", REPORT);
    let from_file = run(&["status", "--file", &file]);
    assert_eq!(code(&from_file), 0, "{}", stdout(&from_file));
    for part in ["slot A, normal", "0.1.0", "Mute         unknown", "lp5036"] {
        assert!(stdout(&from_file).contains(part), "{part}");
    }
    let value = json(&run_with(&["diagnostics", "--file", "-", "--json"], REPORT));
    assert_eq!(value["result"]["boot"]["slot"], "a");
    assert_eq!(value["result"]["microphone"]["state"], "unknown");
    assert!(value["result"]["report"]["i2c"].is_string());
    let short = json(&run_with(&["status", "--file", "-", "--json"], REPORT));
    assert!(short["result"]["report"].is_null());
}

#[test]
fn a_bad_report_never_looks_healthy() {
    let cut = &REPORT[..REPORT.len() / 2];
    for input in ["", "hello", cut] {
        let output = run_with(&["status", "--file", "-", "--json"], input);
        assert_eq!(code(&output), 3);
        json(&output);
    }
    let failing = REPORT.replace("6e6f726d616c00", "626f74682d6661696c696e6700");
    let output = run_with(&["status", "--file", "-", "--json"], &failing);
    assert_eq!(code(&output), 1);
    assert_eq!(json(&output)["result"]["boot"]["reason"], "both-failing");
}

#[test]
fn a_report_cannot_send_escape_codes_to_the_terminal() {
    let evil = REPORT.replace("log.ring ", "log.ring \u{1b}[2J\u{202e}");
    let output = run_with(&["diagnostics", "--file", "-"], &evil);
    assert_eq!(code(&output), 0);
    assert!(!stdout(&output).contains(['\u{1b}', '\u{202e}']));
}

#[test]
fn status_over_http() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        write!(
            stream,
            "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{REPORT}",
            REPORT.len()
        )
        .unwrap();
        String::from_utf8(request).unwrap()
    });
    let url = format!("http://127.0.0.1:{port}/report.txt");
    let output = run(&["status", "--http", &url, "--json"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(json(&output)["result"]["source"], "http");
    assert!(
        server
            .join()
            .unwrap()
            .starts_with("GET /report.txt HTTP/1.")
    );
}

#[cfg(unix)]
fn fake_ssh(temp: &Temp, script: &str) -> Command {
    use std::os::unix::fs::PermissionsExt;
    let file = temp.write("bin/ssh", format!("#!/bin/sh\n{script}\n"));
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = program();
    let path = std::env::var("PATH").unwrap();
    command.env("PATH", format!("{}:{path}", temp.path("bin").display()));
    command.env("FAKE", temp.text());
    command
}

#[cfg(unix)]
#[test]
fn status_over_ssh_sends_the_probe_and_nothing_else() {
    let temp = Temp::new();
    temp.write("report", REPORT);
    let mut command = fake_ssh(
        &temp,
        r#"printf '%s\n' "$@" > "$FAKE/args"; cat > "$FAKE/input"; cat "$FAKE/report""#,
    );
    command.args(["status", "--ssh", "root@echo.example", "--json"]);
    let output = finish(command, "");
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(json(&output)["result"]["source"], "ssh");
    let args = fs::read_to_string(temp.path("args")).unwrap();
    assert!(args.contains("StrictHostKeyChecking=yes\n"));
    assert!(args.ends_with("--\nroot@echo.example\nsh -s\n"), "{args}");
    let input = fs::read_to_string(temp.path("input")).unwrap();
    assert_eq!(input, stdout(&run(&["status", "--print-probe"])));

    let mut command = fake_ssh(&temp, "echo 'Host key verification failed.' >&2; exit 255");
    command.args(["status", "--ssh", "root@echo.example"]);
    let output = finish(command, "");
    assert_eq!(code(&output), 3);
    assert!(stderr(&output).contains("Host key verification failed"));
}

#[cfg(target_os = "linux")]
#[test]
fn the_probe_is_a_valid_script_and_makes_a_readable_report() {
    let temp = Temp::new();
    let probe = run(&["diagnostics", "--print-probe"]);
    let file = temp.write("probe.sh", &probe.stdout);
    let made = Command::new("sh").arg(&file).output().unwrap();
    assert!(made.stderr.is_empty(), "{}", stderr(&made));
    let report = temp.write("report", &made.stdout);
    let output = run(&["status", "--file", &report, "--json"]);
    assert_eq!(code(&output), 1, "{}", stdout(&output));
    assert_eq!(json(&output)["result"]["identified"], false);
    assert_eq!(json(&output)["result"]["boot"], Value::Null);
}

#[test]
fn improv_never_shows_the_password_unasked() {
    let temp = Temp::new();
    let out = temp.path("packet.bin");
    let out = out.to_str().unwrap();
    let args = [
        "improv",
        "wifi",
        "--ssid",
        "Example",
        "--password-stdin",
        "--out",
        out,
    ];
    for output in [
        run_with(&args[..5], "correct horse\n"),
        run_with(&args, "correct horse\n"),
        run_with(&[&args[..5], &["--json"]].concat(), "correct horse\n"),
    ] {
        assert_eq!(code(&output), 0, "{}", stderr(&output));
        for hidden in ["correct", "636f7272656374"] {
            assert!(!stdout(&output).contains(hidden));
            assert!(!stderr(&output).contains(hidden));
        }
    }
    let odd = run_with(
        &["improv", "wifi", "--ssid", "-V", "--password-stdin"],
        "correct horse",
    );
    assert!(stdout(&odd).contains("network   -V"), "{}", stdout(&odd));
    let packet = opendot_ctl::hex(&fs::read(out).unwrap());
    assert_eq!(code(&run_with(&args, "correct horse\n")), 3);
    let parsed = run(&["improv", "parse", "command", &packet, "--json"]);
    assert_eq!(code(&parsed), 0);
    assert!(stdout(&parsed).contains("Example"));
    assert!(!stdout(&parsed).contains("correct"));
    let shown = run(&["improv", "parse", "command", &packet, "--show-password"]);
    assert!(stdout(&shown).contains("correct horse"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(out).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn improv_explains_packets() {
    let state = json(&run(&["improv", "parse", "state", "02", "--json"]));
    assert_eq!(state["result"]["valid"], true);
    for same in ["0x02", "0X02", " 02 "] {
        assert_eq!(code(&run(&["improv", "parse", "state", same])), 0);
    }
    let list = run(&["improv", "parse", "service-data", "0x02 0x01,0:0 00-00 00"]);
    assert_eq!(code(&list), 0, "{}", stderr(&list));
    let bad = run(&["improv", "parse", "command", "0100ff", "--json"]);
    assert_eq!(code(&bad), 1);
    assert_eq!(json(&bad)["result"]["valid"], false);
    let info = json(&run(&["improv", "info", "--json"]));
    assert_eq!(info["result"]["steps"].as_array().unwrap().len(), 6);
}

#[test]
fn the_recovery_guide_prints_all_sections() {
    let all = json(&run(&["recovery-guide", "--json"]));
    let sections = all["result"]["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 6);
    let list = run(&["recovery-guide", "--list"]);
    for section in sections {
        let id = section["id"].as_str().unwrap();
        assert!(stdout(&list).contains(id));
        let one = run(&["recovery-guide", "--section", id]);
        assert!(stdout(&one).contains(section["title"].as_str().unwrap()));
        assert!(stdout(&one).contains("not a permission"));
    }
}

#[test]
fn the_crate_names_no_private_address() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for entry in fs::read_dir(root.join("src")).unwrap() {
        let text = fs::read_to_string(entry.unwrap().path()).unwrap();
        for prefix in ["192.168.", "10.0.", "172.16.", "169.254."] {
            assert!(!text.contains(prefix));
        }
    }
}
