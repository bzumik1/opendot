use std::fs;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::thread::{Builder, sleep};
use std::time::{Duration, Instant};

use bootctl::chosen::BootInfo;
use bootctl::identity::BootId;

use super::{chosen, uuid};

const WRAPPED: [&str; 15] = [
    "open",
    "ioctl",
    "fstatat",
    "clock_gettime",
    "fork",
    "sleep",
    "sync",
    "reboot",
    "bind",
    "dup2",
    "pipe",
    "fcntl",
    "fdopen",
    "read",
    "write",
];
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug)]
pub struct Round {
    pub at: u64,
    pub link: u8,
    pub address: bool,
    pub keepalive_errno: i32,
    pub delay_alive: u64,
    pub delay_confirm: u64,
    pub faults: &'static str,
}

impl Round {
    pub fn at(at: u64) -> Round {
        Round {
            at,
            link: 2,
            address: true,
            keepalive_errno: 0,
            delay_alive: 0,
            delay_confirm: 0,
            faults: "-",
        }
    }

    fn line(&self) -> String {
        format!(
            "{} {} {} {} {} {} {}\n",
            self.at,
            self.link,
            u8::from(self.address),
            self.keepalive_errno,
            self.delay_alive,
            self.delay_confirm,
            self.faults
        )
    }
}

pub struct Board {
    dir: PathBuf,
    parent: Child,
    socket: String,
    commands: Option<ChildStdin>,
    rounds: Option<BufReader<ChildStdout>>,
}

fn supervisor() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(concat!("od_supervisor_", env!("CARGO_CRATE_NAME")));
        let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
        let status = Command::new(cc)
            .args(["-O2", "-Wall", "-Wextra", "-Werror", "-U_FORTIFY_SOURCE"])
            .arg("-DOD_TEST_CHILD_UMASK=0022")
            .args(WRAPPED.map(|f| format!("-Wl,--wrap={f}")))
            .arg(root.join("../buildroot/board/cannoli/stage1/opendot-watchdogd.c"))
            .arg(root.join("tests/supervisor/shim.c"))
            .arg("-o")
            .arg(&out)
            .status()
            .expect("a host C compiler (cc or $CC) is required for the supervisor");
        assert!(status.success(), "compiling the supervisor failed");
        out
    })
}

pub fn socket_name(dir: &Path) -> String {
    format!(
        "opendot/test/{}/{}",
        std::process::id(),
        dir.file_name().unwrap().to_str().unwrap()
    )
}

impl Board {
    pub fn start(dir: &Path, boot: &BootInfo, id: &BootId, first: Round) -> Board {
        Board::start_changed(dir, boot, id, first, |_| {})
    }

    pub fn start_changed(
        dir: &Path,
        boot: &BootInfo,
        id: &BootId,
        first: Round,
        change: impl FnOnce(&Path),
    ) -> Board {
        Board::boot(
            dir,
            boot,
            id,
            first,
            change,
            "",
            (supervisor(), socket_name(dir)),
        )
    }

    pub fn start_closed(
        dir: &Path,
        boot: &BootInfo,
        id: &BootId,
        first: Round,
        closed: &str,
    ) -> Board {
        Board::boot(
            dir,
            boot,
            id,
            first,
            |_| {},
            closed,
            (supervisor(), socket_name(dir)),
        )
    }

    pub fn start_refused(dir: &Path, boot: &BootInfo, first: Round, closed: &str) -> String {
        let mut child = Board::spawn(
            dir,
            boot,
            &super::boot_id(1),
            first,
            |_| {},
            closed,
            (supervisor(), &socket_name(dir)),
        );
        assert_eq!(child.wait().unwrap().code(), Some(1));
        let log = fs::read_to_string(dir.join("kmsg")).unwrap();
        fs::remove_dir_all(dir).unwrap();
        log
    }

    pub fn boot(
        dir: &Path,
        boot: &BootInfo,
        id: &BootId,
        first: Round,
        change: impl FnOnce(&Path),
        closed: &str,
        (program, socket): (&Path, String),
    ) -> Board {
        let mut parent = Board::spawn(dir, boot, id, first, change, closed, (program, &socket));
        let commands = parent.stdin.take();
        let rounds = BufReader::new(parent.stdout.take().unwrap());
        assert!(
            parent.wait().unwrap().success(),
            "{}",
            fs::read_to_string(dir.join("kmsg")).unwrap()
        );
        let mut board = Board {
            dir: dir.to_owned(),
            parent,
            socket,
            commands,
            rounds: Some(rounds),
        };
        board.finish_round();
        board
    }

    fn spawn(
        dir: &Path,
        boot: &BootInfo,
        id: &BootId,
        first: Round,
        change: impl FnOnce(&Path),
        closed: &str,
        (program, socket): (&Path, &str),
    ) -> Child {
        let _ = fs::remove_dir_all(dir);
        let chosen_dir = dir.join("sys/firmware/devicetree/base/chosen");
        for sub in [
            chosen_dir.clone(),
            dir.join("proc/sys/kernel/random"),
            dir.join("proc/net"),
            dir.join("proc/1/root/run"),
            dir.join("proc/20"),
            dir.join("proc/21"),
        ] {
            fs::create_dir_all(sub).unwrap();
        }
        for (name, value) in chosen(boot, &[0x5a; 32]) {
            fs::write(chosen_dir.join(name), value).unwrap();
        }
        for (name, text) in [
            ("events", String::new()),
            ("kmsg", String::new()),
            ("watchdog", String::new()),
            ("proc/sys/kernel/random/boot_id", format!("{}\n", uuid(id))),
            ("proc/20/comm", "wpa_supplicant\n".into()),
            ("proc/21/comm", "udhcpc\n".into()),
            (
                "proc/net/tcp",
                "  sl  local_address rem_address   st\n   0: 00000000:0016 00000000:0000 0A\n"
                    .into(),
            ),
            (
                "proc/net/route",
                "Iface\tDestination\tGateway\tFlags\nwlan0\t00000000\t0101A8C0\t0003\n".into(),
            ),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        change(dir);
        Command::new(program)
            .env("OD_BOARD", dir)
            .env("OD_START", first.line())
            .env("OD_CLOSED", closed)
            .env("OD_SOCKET", socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn finish_round(&mut self) {
        let mut line = String::new();
        self.rounds.as_mut().unwrap().read_line(&mut line).unwrap();
        let next: u64 = line.trim().parse().expect("the supervisor ended");
        self.set_uptime(next - 500);
    }

    pub fn uptime(&self) -> Duration {
        let text = fs::read_to_string(self.path("proc/uptime")).unwrap();
        let (seconds, centis) = text.split_once(' ').unwrap().0.split_once('.').unwrap();
        Duration::from_millis(
            seconds.parse::<u64>().unwrap() * 1000 + centis.parse::<u64>().unwrap() * 10,
        )
    }

    pub fn set_uptime(&self, at: u64) {
        fs::write(
            self.path("proc/uptime"),
            format!("{}.{:02} 1.00\n", at / 100, at % 100),
        )
        .unwrap();
    }

    pub fn round(&mut self, round: Round) {
        self.commands
            .as_mut()
            .unwrap()
            .write_all(round.line().as_bytes())
            .unwrap();
        self.finish_round();
    }

    pub fn socket(&self) -> String {
        self.socket.clone()
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn report(&self) -> PathBuf {
        self.path("proc/1/root/run/opendot/supervisor")
    }

    pub fn mark_reachable(&self) {
        let dir = self.path("proc/1/root/run/opendot");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(["reach", "able"].concat()), "").unwrap();
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.path("kmsg")).unwrap()
    }

    pub fn events(&self) -> Vec<String> {
        fs::read_to_string(self.path("events"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    pub fn keepalives(&self) -> usize {
        self.events()
            .iter()
            .filter(|e| e.starts_with("keepalive "))
            .count()
    }

    pub fn forks(&self) -> [String; 2] {
        let events = self.events();
        let child_of = |parent: &str| {
            let children: Vec<_> = events
                .iter()
                .filter_map(|e| e.strip_prefix("fork ")?.split_once(' '))
                .filter(|(p, _)| *p == parent)
                .map(|(_, child)| child.to_owned())
                .collect();
            assert_eq!(children.len(), 1, "{events:?}");
            children[0].clone()
        };
        let supervisor = child_of(&self.parent.id().to_string());
        let reporter = child_of(&supervisor);
        [supervisor, reporter]
    }

    pub fn supervisor(&self) -> String {
        let parent = format!("fork {} ", self.parent.id());
        self.events()
            .iter()
            .find_map(|e| e.strip_prefix(&parent).map(str::to_owned))
            .unwrap()
    }

    pub fn descriptors(&self, pid: &str) -> Vec<(u32, PathBuf)> {
        let mut all: Vec<_> = fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .map(|fd| {
                let fd = fd.unwrap();
                let number = fd.file_name().to_str().unwrap().parse().unwrap();
                (number, fs::read_link(fd.path()).unwrap())
            })
            .collect();
        all.sort();
        all
    }

    pub fn holds_watchdog(&self, pid: &str) -> usize {
        self.descriptors(pid)
            .iter()
            .filter(|(_, target)| *target == self.path("watchdog"))
            .count()
    }

    pub fn signal_reporter(&self, signal: &str) {
        let status = Command::new("sh")
            .args(["-c", "kill \"-$0\" \"$1\"", signal, &self.forks()[1]])
            .status()
            .unwrap();
        assert!(status.success());
    }

    pub fn stop(&mut self) {
        self.commands = None;
    }

    fn await_end(&mut self) {
        let Some(mut rounds) = self.rounds.take() else {
            return;
        };
        let (ended, closed) = mpsc::channel();
        let waiter = Builder::new().spawn(move || {
            let _ = io::copy(&mut rounds, &mut io::sink());
            let _ = ended.send(());
        });
        if waiter.is_ok() {
            let _ = closed.recv_timeout(PATIENCE);
        }
    }
}

pub fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < end, "never happened: {what}");
        sleep(Duration::from_millis(5));
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        self.stop();
        let _ = self.parent.wait();
        self.await_end();
        let _ = fs::remove_dir_all(&self.dir);
    }
}
