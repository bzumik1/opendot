use opendot_flasher::core::bytes::nonce;
use opendot_flasher::core::simple::outside::{Answer, Login, Reach};
use opendot_flasher::hardware::reach::SshReach;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const HOST: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SECRET: &str = "secret-from-ssh";
const KEY_BYTES: &[u8] = b"the verified key\n";
const NAMES: [&str; 3] = ["opendot-334455.local", "opendot.local", "opendot"];

const FAKE: &str = r#"#!/bin/sh
here=${0%/*}
printf '%s\n' "$@" >> "$here/args"
echo ---- >> "$here/args"
printf 'cwd-pin: ' >> "$here/pins"
cat known_hosts >> "$here/pins"
ls -ld . known_hosts login >> "$here/modes"
cat login >> "$here/keys"
pwd >> "$here/places"
for word; do case $word in root@*) name=${word#root@} ;; esac; done
how=$(cat "$here/$name" 2> /dev/null || cat "$here/default")
case $how in
line) echo 'OPENDOT-REPORT 1 x' ;;
two) echo one; echo two ;;
empty) ;;
stdin) if read -r anything; then echo open; else echo closed; fi ;;
changed)
	echo '@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@' >&2
	echo 'secret-from-ssh' >&2
	printf 'Host key verification failed.\r\n' >&2
	exit 255
	;;
types) echo 'Unable to negotiate with 192.0.2.1 port 22: no matching host key type found. Their offer: ssh-rsa' >&2; exit 255 ;;
quoted) echo 'Received disconnect: Host key verification failed.' >&2; exit 255 ;;
remote) echo 'Host key verification failed.' >&2; exit 1 ;;
unresolved) echo "ssh: Could not resolve hostname $name: secret-from-ssh" >&2; exit 255 ;;
refused) echo "ssh: connect to host $name port 22: Connection refused" >&2; exit 255 ;;
closed) echo 'Connection closed by remote host secret-from-ssh' >&2; exit 255 ;;
denied) echo 'root@x: Permission denied (publickey).' >&2; exit 255 ;;
failed) echo 'OPENDOT-REPORT 1 x'; exit 1 ;;
hang) sleep 30 ;;
quiet-hang) exec >&- 2>&-; sleep 30 ;;
endless) while :; do echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa; done ;;
noisy) while :; do echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa >&2; done ;;
esac
"#;

struct Fake {
    root: PathBuf,
}

impl Fake {
    fn new(how: &str) -> Fake {
        let root = std::env::temp_dir().join(format!("reach-{}", nonce()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("ssh"), FAKE).unwrap();
        fs::set_permissions(root.join("ssh"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("default"), how).unwrap();
        Fake { root }
    }

    fn set(&self, name: &str, how: &str) {
        fs::write(self.root.join(name), how).unwrap();
    }

    fn reach(&self, timeout: u64) -> SshReach {
        SshReach::with(self.root.join("ssh"), Duration::from_millis(timeout), 4096)
    }

    fn login(&self) -> Login {
        Login {
            key: KEY_BYTES.to_vec(),
            host_key: format!("{HOST}\n").into_bytes(),
            names: NAMES.map(str::to_owned).to_vec(),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        let text = fs::read_to_string(self.root.join("args")).unwrap_or_default();
        text.split_terminator("----\n")
            .map(|call| call.lines().map(str::to_owned).collect())
            .collect()
    }

    fn report(&self) -> Answer {
        self.reach(20_000)
            .report(&self.login(), "the command")
            .unwrap()
    }

    fn send(&self) -> Answer {
        self.reach(20_000)
            .send(&self.login(), "the command")
            .unwrap()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn the_arguments_are_the_isolated_ones_of_the_bench() {
    let fake = Fake::new("line");
    assert_eq!(fake.report(), Answer::Line("OPENDOT-REPORT 1 x".to_owned()));
    let mut wanted = vec!["-F", "/dev/null", "-nT", "-i", "login"];
    for option in [
        "BatchMode=yes",
        "ConnectTimeout=5",
        "PreferredAuthentications=publickey",
        "IdentitiesOnly=yes",
        "IdentityAgent=none",
        "ClearAllForwardings=yes",
        "StrictHostKeyChecking=yes",
        "UpdateHostKeys=no",
        "GlobalKnownHostsFile=/dev/null",
        "UserKnownHostsFile=known_hosts",
        "HostKeyAlgorithms=ssh-ed25519",
        "HostKeyAlias=opendot-echo",
    ] {
        wanted.extend(["-o", option]);
    }
    wanted.extend(["root@opendot-334455.local", "the command"]);
    assert_eq!(fake.calls(), [wanted]);
    let pins = fs::read_to_string(fake.root.join("pins")).unwrap();
    assert_eq!(pins, format!("cwd-pin: opendot-echo {HOST}\n"));
    let modes = fs::read_to_string(fake.root.join("modes")).unwrap();
    assert!(
        modes.contains("drwx------") && modes.contains("-rw-------"),
        "{modes}"
    );
}

#[test]
fn every_attempt_uses_the_given_bytes_in_a_private_place_that_is_removed() {
    let fake = Fake::new("unresolved");
    fake.report();
    let keys = fs::read(fake.root.join("keys")).unwrap();
    assert_eq!(keys, KEY_BYTES.repeat(NAMES.len()));
    let modes = fs::read_to_string(fake.root.join("modes")).unwrap();
    assert_eq!(
        modes.matches("-rw-------").count(),
        2 * NAMES.len(),
        "{modes}"
    );
    let places = fs::read_to_string(fake.root.join("places")).unwrap();
    assert_eq!(places.lines().count(), NAMES.len());
    assert!(places.lines().all(|place| !PathBuf::from(place).exists()));
}

#[test]
fn the_options_are_those_of_bench_status() {
    let bench =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../bench-status.py")).unwrap();
    let fake = Fake::new("line");
    fake.report();
    for word in &fake.calls()[0] {
        if let Some((name, _)) = word.split_once('=') {
            assert!(
                bench.contains(&format!("\"{name}=")) || bench.contains(&format!("f\"{name}=")),
                "{name}"
            );
        }
    }
}

#[test]
fn every_name_is_tried_until_one_answers() {
    let fake = Fake::new("unresolved");
    fake.set("opendot", "line");
    assert_eq!(fake.report(), Answer::Line("OPENDOT-REPORT 1 x".to_owned()));
    let asked: Vec<String> = fake
        .calls()
        .iter()
        .map(|call| call[call.len() - 2].clone())
        .collect();
    assert_eq!(asked, NAMES.map(|name| format!("root@{name}")));
}

#[test]
fn each_outcome_has_its_answer() {
    for (how, wanted) in [
        ("changed", Answer::WrongKey),
        ("types", Answer::WrongKey),
        ("quoted", Answer::Silent),
        ("remote", Answer::Silent),
        ("unresolved", Answer::Silent),
        ("refused", Answer::Silent),
        ("closed", Answer::Silent),
        ("denied", Answer::Silent),
        ("failed", Answer::Silent),
        ("two", Answer::Silent),
        ("empty", Answer::Silent),
        ("stdin", Answer::Line("closed".to_owned())),
    ] {
        assert_eq!(Fake::new(how).report(), wanted, "{how}");
    }
}

#[test]
fn a_line_under_another_name_beats_a_wrong_key() {
    let fake = Fake::new("changed");
    fake.set("opendot", "line");
    assert!(matches!(fake.report(), Answer::Line(_)));
    let fake = Fake::new("unresolved");
    fake.set("opendot.local", "changed");
    assert_eq!(fake.report(), Answer::WrongKey);
}

#[test]
fn a_command_is_not_sent_twice() {
    for how in ["closed", "denied", "failed", "remote"] {
        let fake = Fake::new(how);
        assert_eq!(fake.send(), Answer::Silent, "{how}");
        assert_eq!(fake.calls().len(), 1, "{how}");
    }
    let fake = Fake::new("empty");
    assert_eq!(fake.send(), Answer::Line(String::new()));
    assert_eq!(fake.calls().len(), 1);
    let fake = Fake::new("refused");
    fake.set("opendot", "empty");
    assert_eq!(fake.send(), Answer::Line(String::new()));
    assert_eq!(fake.calls().len(), 3);
    assert_eq!(Fake::new("changed").send(), Answer::WrongKey);
}

#[test]
fn a_hanging_or_endless_program_is_ended() {
    for how in ["hang", "quiet-hang", "endless", "noisy"] {
        let fake = Fake::new(how);
        let mut login = fake.login();
        login.names.truncate(1);
        let started = Instant::now();
        let answer = fake.reach(1500).report(&login, "x").unwrap();
        assert_eq!(answer, Answer::Silent, "{how}");
        assert!(started.elapsed() < Duration::from_secs(20), "{how}");
    }
}

#[test]
fn bad_names_keys_and_programs_are_refused_without_output_of_ssh() {
    let fake = Fake::new("line");
    let reach = fake.reach(20_000);
    for name in [
        "-oProxyCommand=x",
        "a b",
        "root@x",
        "Opendot",
        "",
        "a..b",
        "x;y",
    ] {
        let mut login = fake.login();
        login.names = vec![name.to_owned()];
        assert_eq!(
            reach.report(&login, "x").unwrap_err().code,
            "E_ARGS",
            "{name}"
        );
    }
    let mut login = fake.login();
    login.names.clear();
    assert!(reach.send(&login, "x").is_err());
    let mut login = fake.login();
    login.host_key = format!("{HOST} extra\n").into_bytes();
    assert_eq!(reach.report(&login, "x").unwrap_err().code, "E_KEYS");
    let mut login = fake.login();
    login.key.clear();
    assert_eq!(reach.report(&login, "x").unwrap_err().code, "E_KEYS");
    assert!(fake.calls().is_empty());
    let missing = SshReach::with(fake.root.join("none"), Duration::from_secs(1), 10);
    let stop = missing.report(&fake.login(), "x").unwrap_err();
    assert_eq!(stop.code, "E_LINK");
    assert!(!stop.text.contains(SECRET) && !stop.text.contains("none"));
}
