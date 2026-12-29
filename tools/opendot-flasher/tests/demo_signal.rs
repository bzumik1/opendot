mod server;

use serde_json::{Value, json};
use server::{Client, Temp, connect, host, next_of, origin, pair, request, say};
use std::fs;
use std::io::{BufRead, BufReader, Lines};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(30);
const PROMPT: Duration = Duration::from_secs(10);

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn link(lines: &mut Lines<BufReader<ChildStdout>>) -> (u16, String) {
    for line in lines {
        let line = line.unwrap();
        if let Some(rest) = line.strip_prefix("http://127.0.0.1:") {
            let (port, code) = rest.split_once("/#code=").unwrap();
            return (port.parse().unwrap(), code.to_owned());
        }
    }
    panic!("no link was printed");
}

fn page(port: u16, code: &str) -> Client {
    let body = json!({ "code": code }).to_string();
    let headers = [
        host(port),
        origin(port),
        pair("Content-Type", "application/json"),
        pair("Content-Length", &body.len().to_string()),
    ];
    let answer = request(port, "POST", "/api/token", &headers, body.as_bytes());
    let token = answer.json()["token"].clone();
    let mut client = connect(port);
    say(&mut client, json!({"type": "auth", "token": token}));
    client
}

fn until(client: &mut Client, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + LONG;
    loop {
        assert!(Instant::now() < end, "{what} did not come");
        let message = next_of(client, "snapshot", LONG);
        if done(&message["snapshot"]["simple"]) {
            return message["snapshot"]["simple"].clone();
        }
    }
}

fn entries(folder: &Path) -> usize {
    fs::read_dir(folder).unwrap().count()
}

fn interrupted_in_the_plug_screen(close_output: bool) {
    let temp = Temp::new();
    let folder = temp.path("tmp");
    fs::create_dir_all(&folder).unwrap();
    let mut child = Running(
        Command::new(env!("CARGO_BIN_EXE_opendot-flasher"))
            .args(["--demo", "--no-open"])
            .env("TMPDIR", &folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut lines = BufReader::new(child.0.stdout.take().unwrap()).lines();
    let (port, code) = link(&mut lines);
    let mut client = page(port, &code);
    let simple = until(&mut client, "the demo release", |simple| {
        simple["release"]["state"] == "ready"
    });
    say(
        &mut client,
        json!({"type": "act", "id": 1, "action": {"type": "simple", "rev": simple["rev"],
            "do": {"go": "check", "confirm": ["unit", "cable", "only", "power", "stay", "loss"]}}}),
    );
    until(&mut client, "the plug screen", |simple| {
        simple["plug"]["phase"] == "unplug"
    });
    assert!(entries(&folder) > 0);
    let kept = (!close_output).then_some(lines);
    let pid = libc::pid_t::try_from(child.0.id()).unwrap();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
    let end = Instant::now() + PROMPT;
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the program did not end");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(child.0.wait().unwrap().success());
    assert_eq!(entries(&folder), 0);
    drop(kept);
}

#[test]
fn one_ctrl_c_in_the_plug_screen_ends_the_demo_and_leaves_no_folder() {
    interrupted_in_the_plug_screen(false);
}

#[test]
fn one_ctrl_c_ends_the_demo_also_with_a_closed_output() {
    interrupted_in_the_plug_screen(true);
}
