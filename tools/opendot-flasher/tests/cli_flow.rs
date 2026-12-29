mod server;

use opendot_flasher::api::{
    Action, Back, Backend, KeyMode, KeyState, LinkKind, Mode, Outcome, Snapshot, Stop,
};
use opendot_flasher::cli::{self, Io, Options};
use server::*;
use std::io::{Cursor, Read};
use std::sync::Mutex;
use std::time::Duration;

const PLAN: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../web-flasher/shared/plan.json"
));

fn steps() -> Vec<(String, String, bool)> {
    let plan: serde_json::Value = serde_json::from_str(PLAN).unwrap();
    plan["forward"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            (
                step["id"].as_str().unwrap().to_owned(),
                step["kind"].as_str().unwrap().to_owned(),
                step["cold"].as_bool().unwrap_or(false),
            )
        })
        .collect()
}

fn paired(list: &mut [(String, String, bool)]) {
    let plan: serde_json::Value = serde_json::from_str(PLAN).unwrap();
    for (id, kind, _) in list {
        if let Some(other) = plan["pair"].get(id.as_str()) {
            *kind = other["kind"].as_str().unwrap().to_owned();
        }
    }
}

struct Fake {
    snap: Mutex<Snapshot>,
    log: Mutex<Vec<String>>,
    inputs: Mutex<Vec<String>>,
    files: Mutex<Vec<String>>,
    approved: Mutex<Vec<Vec<u8>>>,
    list: Vec<(String, String, bool)>,
}

impl Fake {
    fn new() -> Fake {
        let list = steps();
        let mut snap = blank();
        snap.at = format!("forward/{}", list[0].0);
        snap.versions = vec!["v1".into(), "v2".into()];
        snap.helper = vec!["echo one".into(), "echo two".into()];
        Fake {
            snap: Mutex::new(snap),
            log: Mutex::new(Vec::new()),
            inputs: Mutex::new(Vec::new()),
            files: Mutex::new(Vec::new()),
            approved: Mutex::new(Vec::new()),
            list,
        }
    }

    fn new_pair() -> Fake {
        let mut fake = Fake::new();
        paired(&mut fake.list);
        fake.snap.lock().unwrap().pair = true;
        fake
    }

    fn at(&self, position: usize) {
        let mut snap = self.snap.lock().unwrap();
        snap.position = position;
        snap.at = format!("forward/{}", self.list[position].0);
    }

    fn actions(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Backend for Fake {
    fn snapshot(&self) -> Snapshot {
        self.snap.lock().unwrap().clone()
    }

    fn wait(&self, _seen: u64, _limit: Duration) -> u64 {
        1
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        let mut snap = self.snap.lock().unwrap();
        match action {
            Action::Link { link } => {
                self.log.lock().unwrap().push(format!("link {link:?}"));
                snap.link = link;
                Ok(None)
            }
            Action::Boot => {
                self.log.lock().unwrap().push("boot".into());
                snap.link = LinkKind::None;
                Ok(None)
            }
            Action::Keys { mode, phrase, .. } => {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("keys {mode:?} {phrase:?}"));
                snap.keys = Some(KeyState {
                    mode,
                    device_pub: Some("d".repeat(64)),
                });
                Ok(None)
            }
            Action::Reveal => {
                self.log.lock().unwrap().push("reveal".into());
                Ok(Some("the-api-key".into()))
            }
            Action::Step { at, input } => {
                assert_eq!(at, snap.at);
                let (id, kind, _) = self.list[snap.position].clone();
                self.log.lock().unwrap().push(format!("step {id}"));
                self.inputs.lock().unwrap().push(format!("{input:?}"));
                match kind.as_str() {
                    "confirm" if input.confirm.len() != 5 => {
                        return Err(Stop::new("E_CONFIRM", "Every point must be true."));
                    }
                    "report" if input.report.is_none() => {
                        return Err(Stop::new("E_REPORT", "No report."));
                    }
                    "copy"
                        if input.phrase.as_deref() != Some("ONE COPY") && snap.second.is_none() =>
                    {
                        return Err(Stop::new("E_CONFIRM", "Type ONE COPY."));
                    }
                    "keys" if input.mac.is_none() => {
                        return Err(Stop::new("E_KEYS", "No address."));
                    }
                    "backup" | "attach" | "presave" | "provision" | "write" | "write-pair"
                    | "verify-pair" | "leave"
                        if snap.link != LinkKind::Serial && !input.off =>
                    {
                        return Err(Stop::new("E_LINK", "Connect first."));
                    }
                    _ => {}
                }
                if kind == "leave" {
                    snap.link = LinkKind::None;
                }
                snap.position += 1;
                snap.at = format!("forward/{}", self.list[snap.position].0);
                Ok(None)
            }
            Action::Rollback { input, .. } => {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("rollback {:?}", snap.rollback));
                match (snap.mode, snap.rollback) {
                    (Mode::Forward, _) => {
                        if input.phrase.as_deref() != Some("GO BACK") {
                            return Err(Stop::new("E_CONFIRM", "Type GO BACK."));
                        }
                        snap.mode = Mode::Rollback;
                        snap.rollback = Some(Back::Write);
                        snap.at = "rollback/write".into();
                    }
                    (_, Some(Back::Write)) => {
                        if snap.link != LinkKind::Serial {
                            return Err(Stop::new("E_LINK", "Connect first."));
                        }
                        snap.link = LinkKind::None;
                        snap.rollback = Some(Back::Check);
                        snap.at = "rollback/check".into();
                    }
                    (_, Some(Back::Leave)) => {
                        snap.rollback = Some(Back::Check);
                        snap.at = "rollback/check".into();
                    }
                    (_, Some(Back::Check)) if input.phrase.as_deref() == Some("GO BACK") => {
                        snap.rollback = Some(Back::Write);
                        snap.at = "rollback/write".into();
                    }
                    (_, Some(Back::Check)) => {
                        if input.report.is_none() || !input.cut {
                            return Err(Stop::new("E_REPORT", "No report."));
                        }
                        snap.rollback = Some(Back::Done);
                        snap.at = "rollback/done".into();
                    }
                    _ => {}
                }
                Ok(None)
            }
            other => {
                self.log.lock().unwrap().push(format!("{other:?}"));
                Ok(None)
            }
        }
    }

    fn put_file(&self, role: &str, _size: u64, body: &mut dyn Read) -> Outcome<()> {
        let mut data = Vec::new();
        body.read_to_end(&mut data).unwrap();
        self.files.lock().unwrap().push(role.to_owned());
        if role == "approved" {
            self.approved.lock().unwrap().push(data);
        }
        Ok(())
    }
}

struct Run {
    out: String,
    result: Result<(), Stop>,
    left: String,
}

fn run(input: &str, tty: bool, work: impl FnOnce(&mut Io) -> Result<(), Stop>) -> Run {
    let mut reader = Cursor::new(input.as_bytes().to_vec());
    let mut out: Vec<u8> = Vec::new();
    let result = {
        let mut io = Io {
            input: &mut reader,
            out: &mut out,
            tty,
            live: false,
        };
        work(&mut io)
    };
    let position = reader.position() as usize;
    Run {
        out: String::from_utf8(out).unwrap(),
        result,
        left: input[position..].to_owned(),
    }
}

struct Kit {
    _temp: Temp,
    options: Options,
}

fn kit() -> Kit {
    let temp = Temp::new();
    temp.write("package/SHA256SUMS", b"sums");
    temp.write("package/v1/ORIGIN", b"one");
    temp.write("package/v2/ORIGIN", b"two");
    temp.write("package/notes.txt", b"ignored");
    temp.write("approved", b"list");
    temp.write("uboot", b"boot");
    temp.write("flasher", b"flasher");
    for name in [
        "approver.pub",
        "controller.pub",
        "install.pub",
        "control.pub",
        "ha-ca.pem",
    ] {
        temp.write(&format!("keys/{name}"), b"public");
    }
    let options = Options {
        package: Some(temp.path("package")),
        approved: Some(temp.path("approved")),
        uboot: Some(temp.path("uboot")),
        flasher: Some(temp.path("flasher")),
        keys: Some(temp.path("keys")),
        ..Options::default()
    };
    Kit {
        _temp: temp,
        options,
    }
}

fn pair_kit() -> Kit {
    let mut kit = kit();
    for name in ["uboot_a", "uboot_b"] {
        kit._temp.write(name, b"half");
    }
    kit.options.uboot = None;
    kit.options.uboot_a = Some(kit._temp.path("uboot_a"));
    kit.options.uboot_b = Some(kit._temp.path("uboot_b"));
    kit
}

fn script(list: &[(String, String, bool)], until: &str) -> String {
    let mut text = String::new();
    let pair = list.iter().any(|(_, kind, _)| kind == "write-pair");
    for (id, kind, cold) in list {
        if id == until {
            break;
        }
        match kind.as_str() {
            "confirm" => text.push_str("yes\n".repeat(5).as_str()),
            "report" => {
                if *cold {
                    text.push_str("yes\n");
                }
                text.push_str("OPENDOT-REPORT 1 stub\n");
            }
            "copy" => text.push_str("ONE COPY\n"),
            "package" if pair => text.push_str("v1\nv2\nabc\ndef\n"),
            "package" => text.push_str("v1\nv2\nabc\n"),
            "write-pair" => text.push_str("yes\n"),
            "keys" => text.push_str(&format!(
                "import\n{}\nkitchen\n",
                ["AA", "BB", "CC", "DD", "EE", "FF"].join(":")
            )),
            _ => {}
        }
    }
    text
}

#[test]
fn whole_flow_with_piped_input() {
    let kit = kit();
    let fake = Fake::new();
    let list = fake.list.clone();
    let input = script(&list, "no-such-step");
    let result = run(&input, false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    result.result.unwrap();
    assert_eq!(result.left, "", "the script was not used up");
    assert!(
        result
            .out
            .contains("Step 1 of 43: Hardware and safety check")
    );
    let actions = fake.actions();
    let steps_run: Vec<&String> = actions
        .iter()
        .filter(|line| line.starts_with("step "))
        .collect();
    assert_eq!(steps_run.len(), list.len() - 1);
    assert!(!actions.iter().any(|line| line == "reveal"));
    assert!(actions.iter().any(|line| line.starts_with("keys Import")));
    let first_write = actions
        .iter()
        .position(|line| line == "step system-b")
        .unwrap();
    let serial_before = actions[..first_write]
        .iter()
        .rposition(|line| line == "link Serial")
        .unwrap();
    assert!(serial_before < first_write);
    let files = fake.files.lock().unwrap().clone();
    assert!(files.contains(&"package/v1/ORIGIN".to_owned()));
    assert!(files.contains(&"package/SHA256SUMS".to_owned()));
    assert!(!files.iter().any(|role| role.contains("notes")));
    assert!(files.contains(&"public/approver.pub".to_owned()));
    assert!(files.contains(&"stage/ha-ca.pem".to_owned()));
    assert!(files.contains(&"uboot".to_owned()) && files.contains(&"approved".to_owned()));
    assert!(
        !result
            .out
            .contains(&["AA", "BB", "CC", "DD", "EE", "FF"].join(":"))
    );
    assert!(!result.out.contains("the-api-key"));
    assert!(result.out.contains("only on a terminal"));
}

#[test]
fn whole_flow_with_a_stamped_pair() {
    let kit = pair_kit();
    let fake = Fake::new_pair();
    let list = fake.list.clone();
    let input = script(&list, "no-such-step");
    let result = run(&input, false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    result.result.unwrap();
    assert_eq!(result.left, "", "the script was not used up");
    let files = fake.files.lock().unwrap().clone();
    assert!(files.contains(&"uboot_a".to_owned()) && files.contains(&"uboot_b".to_owned()));
    assert!(!files.contains(&"uboot".to_owned()));
    let inputs = fake.inputs.lock().unwrap().join("\n");
    assert!(inputs.contains("uboot_sha_a: Some(\"abc\")"));
    assert!(inputs.contains("uboot_sha_b: Some(\"def\")"));
    assert_eq!(
        result
            .out
            .matches("only that connection can repair the Echo")
            .count(),
        1
    );
    assert!(result.out.contains("Write U-Boot, both copies"));
}

#[test]
fn the_pair_is_written_only_after_a_yes_and_repeated_without_one() {
    let kit = pair_kit();
    let fake = Fake::new_pair();
    let index = fake
        .list
        .iter()
        .position(|(_, kind, _)| kind == "write-pair")
        .unwrap();
    fake.at(index);
    let result = run("no\nq\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_CONFIRM");
    assert!(fake.actions().is_empty());
    fake.snap.lock().unwrap().started = true;
    let result = run("", false, |io| cli::guided(&fake, None, &kit.options, io));
    assert!(!result.out.contains("Type yes to write both copies"));
    assert!(fake.actions().contains(&"step uboot-a".to_owned()));
}

#[test]
fn the_kind_of_uboot_is_asked_and_a_mixture_is_refused() {
    let mut kit = pair_kit();
    let fake = Fake::new();
    let index = fake
        .list
        .iter()
        .position(|(_, kind, _)| kind == "package")
        .unwrap();
    fake.at(index);
    kit.options.uboot = Some(kit._temp.path("uboot"));
    let result = run("q\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_PACKAGE");
    kit.options.uboot = None;
    kit.options.uboot_a = None;
    kit.options.uboot_b = None;
    let result = run("both\nq\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_FILE");
    assert!(fake.files.lock().unwrap().is_empty());
    let answers = format!(
        "pair\n{}\n{}\nv1\nv2\nabc\ndef\nq\n",
        kit._temp.path("uboot_a").display(),
        kit._temp.path("uboot_b").display()
    );
    let _ = run(&answers, false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert!(
        fake.actions()
            .contains(&format!("step {}", fake.list[index].0))
    );
    assert!(fake.files.lock().unwrap().contains(&"uboot_b".to_owned()));
}

#[test]
fn a_cold_step_needs_a_yes_for_the_power_cut() {
    let kit = kit();
    let fake = Fake::new();
    let index = fake.list.iter().position(|(_, _, cold)| *cold).unwrap();
    fake.at(index);
    let result = run("no\nq\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_CONFIRM");
    assert!(fake.actions().is_empty());
}

#[test]
fn a_wrong_confirmation_stops_before_any_action() {
    let kit = kit();
    let fake = Fake::new();
    let result = run("yes\nyes\nno\nq\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_CONFIRM");
    assert!(fake.actions().is_empty());
    assert!(result.out.contains("Stopped:"));
}

#[test]
fn ended_input_stops_without_a_guess() {
    let kit = kit();
    let fake = Fake::new();
    let result = run("yes\nyes\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_INPUT");
    assert!(fake.actions().is_empty());
}

#[test]
fn backend_errors_can_be_retried() {
    let kit = kit();
    let again = {
        let fake = Fake::new();
        let index = fake
            .list
            .iter()
            .position(|(_, kind, _)| kind == "copy")
            .unwrap();
        fake.at(index);
        let result = run("nope\n\nONE COPY\nq\n", false, |io| {
            cli::guided(&fake, None, &kit.options, io)
        });
        assert_eq!(
            fake.actions()
                .iter()
                .filter(|line| line.starts_with("step copy"))
                .count(),
            2
        );
        result
    };
    assert!(again.out.contains("Type ONE COPY"));
}

#[test]
fn the_flasher_is_loaded_when_the_serial_port_is_missing() {
    let kit = kit();
    let fake = Fake::new();
    let index = fake
        .list
        .iter()
        .position(|(_, kind, _)| kind == "backup")
        .unwrap();
    fake.at(index);
    struct Refusing<'a>(&'a Fake);
    impl Backend for Refusing<'_> {
        fn snapshot(&self) -> Snapshot {
            self.0.snapshot()
        }
        fn wait(&self, seen: u64, limit: Duration) -> u64 {
            self.0.wait(seen, limit)
        }
        fn act(&self, action: Action) -> Outcome<Option<String>> {
            if matches!(
                action,
                Action::Link {
                    link: LinkKind::Serial
                }
            ) && !self.0.actions().iter().any(|line| line == "boot")
            {
                return Err(Stop::new("E_LINK", "No serial port."));
            }
            self.0.act(action)
        }
        fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
            self.0.put_file(role, size, body)
        }
    }
    let backend = Refusing(&fake);
    let result = run("\n", false, |io| {
        cli::guided(&backend, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_INPUT");
    let actions = fake.actions();
    assert_eq!(&actions[..3], ["link Fastboot", "boot", "link Serial"]);
    assert_eq!(actions[3], "step backup");
    assert!(fake.files.lock().unwrap().contains(&"flasher".to_owned()));
}

#[test]
fn the_key_is_shown_only_on_a_terminal_after_a_phrase() {
    let kit = kit();
    let last = |fake: &Fake| fake.at(fake.list.len() - 1);
    let fake = Fake::new();
    last(&fake);
    let shown = run("SHOW KEY\n", true, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    shown.result.unwrap();
    assert!(shown.out.contains("API key: the-api-key"));
    let fake = Fake::new();
    last(&fake);
    let declined = run("no\n", true, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    declined.result.unwrap();
    assert!(!declined.out.contains("the-api-key"));
    assert!(fake.actions().is_empty());
    let fake = Fake::new();
    last(&fake);
    let piped = run("SHOW KEY\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    piped.result.unwrap();
    assert!(!piped.out.contains("the-api-key"));
    assert!(fake.actions().is_empty());
}

#[test]
fn wifi_is_offered_at_the_end() {
    let kit = kit();
    let fake = Fake::new();
    fake.at(fake.list.len() - 1);
    let wifi = MockWifi;
    let result = run("yes\nhome\nsecret-value\n", false, |io| {
        cli::guided(&fake, Some(&wifi), &kit.options, io)
    });
    result.result.unwrap();
    assert!(result.out.contains("The Wi-Fi details were accepted."));
    assert!(!result.out.contains("secret-value"));
    let broken = run("home\nsecret-value\n", false, |io| {
        cli::wifi_flow(&MockWifi, io)
    });
    assert!(broken.result.is_ok());
    let failed = run("broken\nsecret-value\n", false, |io| {
        cli::wifi_flow(&MockWifi, io)
    });
    assert_eq!(failed.result.unwrap_err().code, "E_WIFI");
}

#[test]
fn the_way_back() {
    let kit = kit();
    let fake = Fake::new();
    fake.at(20);
    let input = "go back\nq\n";
    let refused = run(input, false, |io| cli::rollback(&fake, &kit.options, io));
    assert_eq!(refused.result.unwrap_err().code, "E_CONFIRM");
    assert_eq!(fake.snapshot().mode, Mode::Forward);
    let fake = Fake::new();
    fake.at(20);
    let done = run("GO BACK\nyes\nOPENDOT-REPORT 1 stub\n", false, |io| {
        cli::rollback(&fake, &kit.options, io)
    });
    done.result.unwrap();
    assert!(done.out.contains("The way back is finished."));
    let actions = fake.actions();
    assert_eq!(
        actions
            .iter()
            .filter(|line| line.starts_with("rollback"))
            .count(),
        3
    );
    assert!(actions.iter().any(|line| line == "link Serial"));
}

#[test]
fn guided_continues_into_the_way_back_when_a_rollback_is_running() {
    let kit = kit();
    let fake = Fake::new();
    {
        let mut snap = fake.snap.lock().unwrap();
        snap.mode = Mode::Rollback;
        snap.rollback = Some(Back::Check);
        snap.at = "rollback/check".into();
    }
    let result = run("yes\nOPENDOT-REPORT 1 stub\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    result.result.unwrap();
    assert_eq!(fake.snapshot().rollback, Some(Back::Done));
}

#[test]
fn the_way_back_can_write_again_when_the_old_software_does_not_start() {
    let kit = kit();
    let fake = Fake::new();
    fake.at(20);
    let done = run(
        "GO BACK\nGO BACK\nyes\nOPENDOT-REPORT 1 stub\n",
        false,
        |io| cli::rollback(&fake, &kit.options, io),
    );
    done.result.unwrap();
    assert!(done.out.contains("type GO BACK to write it again"));
    let steps: Vec<String> = fake.actions().into_iter().collect();
    assert_eq!(
        steps,
        [
            "rollback None",
            "link Serial",
            "rollback Some(Write)",
            "rollback Some(Check)",
            "link Serial",
            "rollback Some(Write)",
            "rollback Some(Check)",
        ]
    );
}

#[test]
fn keys_modes() {
    let kit = kit();
    let fake = Fake::new();
    let index = fake
        .list
        .iter()
        .position(|(_, kind, _)| kind == "keys")
        .unwrap();
    fake.at(index);
    kit._temp.write("signed-1", b"signed once");
    kit._temp.write("signed-2", b"signed again");
    let (first, second) = (kit._temp.path("signed-1"), kit._temp.path("signed-2"));
    let backend = Failing {
        fake: &fake,
        steps: Mutex::new(vec![Stop::new("E_APPROVED", "Not signed by this key.")]),
        serial: Mutex::new(Vec::new()),
    };
    let result = run(
        &format!(
            "generate\nNO CONTROLLER\n{}\nAABBCCDDEEFF\n\n\n{}\nAABBCCDDEEFF\n\n",
            first.display(),
            second.display()
        ),
        false,
        |io| cli::guided(&backend, None, &kit.options, io),
    );
    assert!(result.result.is_err());
    assert_eq!(
        *fake.approved.lock().unwrap(),
        [b"signed once".to_vec(), b"signed again".to_vec()]
    );
    assert_eq!(fake.actions()[1], "step keys");
    assert!(result.out.contains("keys/private/approver.pem"));
    assert!(fake.actions()[0].starts_with("keys Generate Some(\"NO CONTROLLER\")"));
    assert!(result.out.contains(&"d".repeat(64)));
    let fake = Fake::new();
    fake.at(index);
    let silent = run("none\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert!(silent.result.is_err());
    assert!(fake.actions().is_empty());
    let fake = Fake::new();
    fake.at(index);
    {
        let mut snap = fake.snap.lock().unwrap();
        snap.keys = Some(KeyState {
            mode: KeyMode::NoUpdates,
            device_pub: None,
        });
    }
    let publisher = "e".repeat(64);
    let result = run(&format!("AABBCCDDEEFF\n\n{publisher}\n"), false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert!(result.result.is_err());
    assert!(fake.inputs.lock().unwrap()[0].contains(&publisher));
}

#[test]
fn guided_offers_only_the_way_back_when_copy_b_was_seen() {
    let kit = kit();
    let fake = Fake::new();
    for (index, (_, kind, _)) in fake.list.iter().enumerate() {
        if kind != "report" {
            continue;
        }
        fake.at(index);
        fake.snap.lock().unwrap().barred = true;
        let result = run("", false, |io| cli::guided(&fake, None, &kit.options, io));
        assert_eq!(result.result.unwrap_err().code, "E_INPUT");
        assert!(result.out.contains("Only the way back is left"));
        assert!(result.out.contains("Type GO BACK"));
        for word in ["10 seconds", "SSH", "Paste", "trial", "Step "] {
            assert!(!result.out.contains(word), "{word}");
        }
    }
    assert!(fake.actions().is_empty());
}

struct Failing<'a> {
    fake: &'a Fake,
    steps: Mutex<Vec<Stop>>,
    serial: Mutex<Vec<Stop>>,
}

impl Backend for Failing<'_> {
    fn snapshot(&self) -> Snapshot {
        self.fake.snapshot()
    }

    fn wait(&self, seen: u64, limit: Duration) -> u64 {
        self.fake.wait(seen, limit)
    }

    fn act(&self, action: Action) -> Outcome<Option<String>> {
        let list = match &action {
            Action::Step { input, .. } => {
                self.fake
                    .inputs
                    .lock()
                    .unwrap()
                    .push(format!("tried {input:?}"));
                Some(&self.steps)
            }
            Action::Link {
                link: LinkKind::Serial,
            } => Some(&self.serial),
            _ => None,
        };
        if let Some(stop) = list.and_then(|list| list.lock().unwrap().pop()) {
            return Err(stop);
        }
        self.fake.act(action)
    }

    fn put_file(&self, role: &str, size: u64, body: &mut dyn Read) -> Outcome<()> {
        self.fake.put_file(role, size, body)
    }
}

fn failing(fake: &Fake, kind: &str, stop: Stop) -> usize {
    let index = fake.list.iter().position(|step| step.1 == kind).unwrap();
    fake.at(index);
    let kit = kit();
    let backend = Failing {
        fake,
        steps: Mutex::new(vec![stop]),
        serial: Mutex::new(Vec::new()),
    };
    let result = run("ONE COPY\n", false, |io| {
        cli::guided(&backend, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_INPUT", "{}", result.out);
    index
}

#[test]
fn a_second_folder_that_fails_can_be_given_up() {
    for (kind, code) in [("copy", "E_UNEXPECTED"), ("attach", "E_COPY")] {
        let fake = Fake::new();
        fake.snap.lock().unwrap().second = Some("second".into());
        let index = failing(&fake, kind, Stop::new(code, "no space"));
        let inputs = fake.inputs.lock().unwrap().clone();
        assert!(!inputs[0].contains("ONE COPY"), "{kind}");
        assert!(inputs[1].contains("ONE COPY"), "{kind}");
        assert!(fake.snapshot().position > index, "{kind}");
        assert!(
            inputs[3..].iter().all(|line| !line.contains("ONE COPY")),
            "{kind}"
        );
    }
}

#[test]
fn an_echo_that_is_off_can_be_left() {
    let fake = Fake::new();
    fake.snap.lock().unwrap().flasher = true;
    let index = fake.list.iter().position(|step| step.1 == "leave").unwrap();
    fake.at(index);
    let kit = kit();
    let backend = Failing {
        fake: &fake,
        steps: Mutex::new(Vec::new()),
        serial: Mutex::new(vec![Stop::new("E_LINK", "No serial port.")]),
    };
    let result = run("OFF\n", false, |io| {
        let first = cli::guided(&backend, None, &kit.options, io);
        assert!(fake.snapshot().position > index);
        first
    });
    assert_eq!(result.result.unwrap_err().code, "E_INPUT");
    assert!(fake.inputs.lock().unwrap()[0].contains("off: true"));
}

#[test]
fn an_interrupted_write_is_never_answered_with_a_restart() {
    let fake = Fake::new();
    fake.snap.lock().unwrap().started = true;
    let kit = kit();
    let index = fake.list.iter().position(|step| step.1 == "write").unwrap();
    fake.at(index);
    let backend = Failing {
        fake: &fake,
        steps: Mutex::new(Vec::new()),
        serial: Mutex::new(vec![Stop::new("E_LINK", "No serial port.")]),
    };
    let result = run("\n", false, |io| {
        cli::guided(&backend, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_INPUT");
    assert!(result.out.contains("Do not cut the power"));
    assert!(!result.out.contains("Start the U-Boot of OpenDot from RAM"));
    assert_eq!(fake.actions()[0], "link Serial");
    assert!(fake.actions()[1].starts_with("step "));
}

fn first_write(serial: Vec<Stop>, input: &str) -> (Fake, Run) {
    let fake = Fake::new();
    let kit = kit();
    let index = fake.list.iter().position(|step| step.1 == "write").unwrap();
    fake.at(index);
    let backend = Failing {
        fake: &fake,
        steps: Mutex::new(Vec::new()),
        serial: Mutex::new(serial),
    };
    let done = run(input, false, |io| {
        cli::guided(&backend, None, &kit.options, io)
    });
    (fake, done)
}

#[test]
fn a_refused_echo_is_named_and_never_answered_with_a_restart() {
    let (_, done) = first_write(vec![Stop::new("E_DEVICE", "Another Echo.")], "q\n");
    assert_eq!(done.result.unwrap_err().code, "E_DEVICE");
    assert!(done.out.contains("Another Echo."));
    assert!(!done.out.contains("Start the U-Boot of OpenDot from RAM"));
}

#[test]
fn a_port_that_cannot_be_opened_is_named_and_can_be_tried_again() {
    let (fake, done) = first_write(
        vec![Stop::new("E_LINK", "The port is not yours.")],
        "RUNNING\n",
    );
    assert!(done.out.contains("The port is not yours."));
    assert_eq!(fake.actions()[0], "link Serial");
    assert!(fake.actions()[1].starts_with("step "));
}

fn asked_for_a_report(id: &str) -> String {
    let kit = kit();
    let fake = Fake::new();
    fake.at(fake.list.iter().position(|step| step.0 == id).unwrap());
    let result = run("q\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    let (step, _) = result.out.split_once("Paste the answer here").unwrap();
    assert!(!step.contains("/run/opendot/reachable"), "{id}");
    step.to_owned()
}

fn assert_in_order(text: &str, parts: &[&str], id: &str) {
    let mut from = 0;
    for part in parts {
        let at = text[from..].find(part);
        from += at.unwrap_or_else(|| panic!("{id}: {part}\n{text}")) + part.len();
    }
}

#[test]
fn a_trial_needs_no_confirmation_and_says_what_a_miss_means() {
    for (id, start) in [
        ("trial-b", "Start the trial. Paste all of these lines"),
        ("trial-a", "/usr/sbin/opendot-ota-restart try-a"),
        ("fit-trial-a", "/usr/sbin/opendot-ota-restart try-a"),
    ] {
        let text = asked_for_a_report(id);
        assert_in_order(
            &text,
            &[
                "Open an SSH session to the Echo.",
                start,
                "Get the answer from the Echo within four minutes after the restart.",
                "About five and a half minutes after the restart",
                "An answer that you already have stays valid, even if you paste it later.",
                "No answer in time? Nothing is broken.",
                "start this trial again from the first step.",
                "Paste this one line in the SSH session:",
            ],
            id,
        );
        assert!(text.contains("wait for the restart and open a new SSH session"));
        assert!(!text.contains("two minutes"), "{id}");
    }
}

#[test]
fn the_wait_after_a_trial_fits_a_trial_that_nobody_confirmed() {
    for id in ["back-a", "back-b", "fit-back-b"] {
        let text = asked_for_a_report(id);
        assert_in_order(
            &text,
            &[
                "This takes about five and a half minutes",
                "Open an SSH session to the Echo.",
                "Paste this one line in the SSH session:",
            ],
            id,
        );
        assert!(!text.contains("two minutes"), "{id}");
    }
}

#[test]
fn the_first_report_does_not_wait_for_a_restart() {
    let text = asked_for_a_report("baseline");
    assert!(text.contains("Open an SSH session to the Echo."));
    assert!(!text.contains("restarted by itself"));
}

#[test]
fn a_missing_restart_helper_stops_the_trial() {
    let fake = Fake::new();
    fake.snap.lock().unwrap().helper.clear();
    let index = fake
        .list
        .iter()
        .position(|step| step.0 == "trial-b")
        .unwrap();
    fake.at(index);
    let kit = kit();
    let result = run("q\n", false, |io| {
        cli::guided(&fake, None, &kit.options, io)
    });
    assert_eq!(result.result.unwrap_err().code, "E_TOOL");
    assert!(!result.out.contains("touch /run/opendot/reachable"));
}
