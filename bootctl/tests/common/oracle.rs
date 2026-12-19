use std::cell::RefCell;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

use bootctl::chosen::BootReason;
use bootctl::uboot::{Action, Decision, Key, Reason};

fn uboot_board_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../bootloader/u-boot/src/board/opendot/cannoli")
}

fn build_oracle() -> PathBuf {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(concat!("od_oracle_", env!("CARGO_CRATE_NAME")));
    let board = uboot_board_dir();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let status = Command::new(cc)
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&board)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle/driver.c"))
        .arg(board.join("opendot_ab.c"))
        .arg("-o")
        .arg(&out)
        .status()
        .expect("a host C compiler (cc or $CC) is required for the U-Boot oracle");
    assert!(status.success(), "compiling the U-Boot oracle failed");
    out
}

fn oracle_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| std::env::var_os("OPENDOT_ORACLE").map_or_else(build_oracle, PathBuf::from))
}

pub fn run_oracle(input: &str) -> Vec<String> {
    let bin = oracle_bin();
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("oracle runs");
    let mut stdin = child.stdin.take().unwrap();
    let data = input.to_owned();
    let writer = std::thread::spawn(move || stdin.write_all(data.as_bytes()).unwrap());
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

pub fn hex(buf: &[u8]) -> String {
    let mut s = String::with_capacity(buf.len() * 2);
    for b in buf {
        write!(s, "{b:02x}").unwrap();
    }
    s
}

fn action_index(a: Action) -> u8 {
    match a {
        Action::Diagnostics => 0,
        Action::Manual => 1,
        Action::BothFailing => 2,
        Action::Boot => 3,
        Action::Stop => 4,
    }
}

fn reason_index(r: Reason) -> usize {
    match r {
        Reason::Boot(b) => BootReason::ALL.iter().position(|x| *x == b).unwrap(),
        Reason::Diagnostics => 10,
    }
}

pub fn fmt_decision(d: &Decision) -> String {
    format!(
        "{} {} {} {} {} {} {} {} {} {} {} {}",
        action_index(d.action),
        reason_index(d.reason),
        d.slot.index(),
        d.committed.index(),
        u8::from(d.trial),
        u8::from(d.record_valid),
        d.flags,
        d.tried,
        d.state,
        d.fail_count,
        d.seq,
        d.reg
    )
}

struct Loader {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Loader {
    fn start() -> Loader {
        let mut child = Command::new(oracle_bin())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("oracle runs");
        Loader {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn ask(&mut self, line: &str) -> String {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.flush().unwrap();
        let mut answer = String::new();
        self.stdout.read_line(&mut answer).unwrap();
        answer.trim_end().to_owned()
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.wait();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CBoot {
    pub copy: i32,
    pub slot: u8,
    pub trial: bool,
    pub seq: u32,
    pub reg: u32,
    pub stopped: bool,
    pub decision: String,
}

pub fn key_index(key: Key) -> u8 {
    match key {
        Key::None => 0,
        Key::Short => 1,
        Key::Long => 2,
    }
}

pub fn c_boot(reg: u32, key: Key, copies: [Option<&[u8]>; 2], loads: [bool; 2]) -> CBoot {
    thread_local! {
        static LOADER: RefCell<Loader> = RefCell::new(Loader::start());
    }
    let [copy0, copy1] = copies.map(|c| c.map_or_else(|| "-".to_owned(), hex));
    let mask = u8::from(loads[0]) | u8::from(loads[1]) << 1;
    let line = format!("B 2 {reg:x} {} {mask} {copy0} {copy1}\n", key_index(key));
    let answer = LOADER.with_borrow_mut(|l| l.ask(&line));
    let (copy, decision) = answer.split_once(' ').expect("oracle answer");
    let f: Vec<u32> = decision.split(' ').map(|v| v.parse().unwrap()).collect();
    assert_eq!(f.len(), 12, "oracle answer {answer}");
    CBoot {
        copy: copy.parse().unwrap(),
        slot: f[2] as u8,
        trial: f[4] != 0,
        seq: f[10],
        reg: f[11],
        stopped: f[0] == u32::from(action_index(Action::Stop)),
        decision: decision.to_owned(),
    }
}
